//! The image entrypoint (behind tini), installed under the name `swiftly-engine`: `serve` starts the
//! newest verified binary from `<config>/updates` when it is newer than the image's own, else the
//! image's, and rolls back a version that does not start (`engine_update::launcher`). Every other
//! command goes to the binary the server runs with.
//!
//! The switch to PUID/PGID happens here, before anything is looked at: a download never runs as
//! root, and the launcher owns what it writes and may signal its child without extra capabilities.

use std::ffi::OsString;
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use engine_server::privdrop;
use engine_update::launcher::{Opts, go_back, run, tool_binary};

/// Becomes `binary`; returns only when that fails.
#[cfg(unix)]
fn become_binary(binary: &Path, args: &[OsString]) -> ExitCode {
    use std::os::unix::process::CommandExt;
    let e = std::process::Command::new(binary).args(args).exec();
    eprintln!("swiftly-launcher: can not run {}: {e}", binary.display());
    ExitCode::from(127)
}

#[cfg(not(unix))]
fn become_binary(_: &Path, _: &[OsString]) -> ExitCode {
    ExitCode::from(127)
}

/// `go-back [--to <copy>] [--yes]`: the launcher's own command, because the engine that runs may be
/// the broken one.
fn back(opts: &Opts) -> ExitCode {
    let args: Vec<&str> = opts
        .args
        .iter()
        .skip(1)
        .filter_map(|a| a.to_str())
        .collect();
    let (to, yes) = match args[..] {
        [] => (None, false),
        ["--yes"] => (None, true),
        ["--to", name] => (Some(name), false),
        ["--to", name, "--yes"] | ["--yes", "--to", name] => (Some(name), true),
        _ => {
            eprintln!("usage: swiftly-engine go-back [--to <file in /config/backups>] [--yes]");
            return ExitCode::from(2);
        }
    };
    match go_back(opts, to, yes) {
        Ok(line) => {
            println!("{line}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("swiftly-engine: {e}");
            ExitCode::FAILURE
        }
    }
}

fn main() -> ExitCode {
    let mut args: Vec<OsString> = std::env::args_os().skip(1).collect();
    // `docker run <image> swiftly-engine admin ...`: the entrypoint already is the engine.
    if args.first().is_some_and(|a| a == "swiftly-engine") {
        args.remove(0);
    }
    if args.is_empty() {
        args.push("serve".into());
    }
    let env =
        |name: &str, default: &str| std::env::var(name).unwrap_or_else(|_| default.to_owned());
    let ready_secs = env("SWIFTLY_UPDATE_READY_SECS", "").parse().unwrap_or(600);
    let mut opts = Opts {
        config_dir: env("SWIFTLY_CONFIG_DIR", "/config").into(),
        image_binary: env(
            "SWIFTLY_IMAGE_BINARY",
            "/usr/local/lib/swiftly/swiftly-engine",
        )
        .into(),
        image_version: engine_server::VERSION.to_owned(),
        // The launcher is built together with the image's engine.
        image_schema: u32::try_from(engine_db::schema_version()).ok(),
        key: engine_update::release_key(),
        platform: engine_update::manifest::platform(),
        ready_timeout: Duration::from_secs(ready_secs),
        stop_timeout: Duration::from_secs(60),
        read_again: Duration::from_secs(5),
        settled_after: Duration::from_secs(3600),
        port: None,
        check_copy: Some(engine_server::dbsafe::copy_is_good),
        args,
        env: Vec::new(),
    };
    let command = opts.args.first().and_then(|a| a.to_str()).unwrap_or("");
    match command {
        "serve" => opts.port = Some(engine_server::Config::load().map_or(8096, |c| c.port)),
        // Only asks the port; runs every 30 s, so no checksums here.
        "healthcheck" => return become_binary(&opts.image_binary, &opts.args),
        _ => {
            // Before the check, so that nobody else can swap the program between check and start.
            if let Err(e) = privdrop::drop_to_owner(&opts.config_dir) {
                eprintln!("swiftly-launcher: {e}");
                return ExitCode::FAILURE;
            }
            if command == "go-back" {
                return back(&opts);
            }
            return become_binary(&tool_binary(&opts), &opts.args);
        }
    }
    // No other thread exists yet. Fails closed, like the engine itself.
    match privdrop::drop_privileges() {
        Ok(notes) => {
            for n in notes {
                eprintln!("swiftly-launcher: {n}");
            }
        }
        Err(e) => {
            eprintln!("swiftly-launcher: {e}");
            return ExitCode::FAILURE;
        }
    }
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("swiftly-launcher: can not start: {e}");
            return ExitCode::FAILURE;
        }
    };
    let code = rt.block_on(run(&opts));
    ExitCode::from(u8::try_from(code.clamp(0, 255)).unwrap_or(1))
}
