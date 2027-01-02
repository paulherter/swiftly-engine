//! `swiftly-engine [serve|healthcheck|backup <file>|restore <file>|recovery-code [--stdin]|admin reset-password <user>|admin add-user <name>]`. `serve` is the
//! default. The others work on the config folder directly (the server may be stopped).

use std::io::{IsTerminal, Read, Write};
use std::net::TcpStream;
use std::process::ExitCode;
use std::sync::{Arc, OnceLock, RwLock};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::Request;
use axum::response::IntoResponse;
use tower::ServiceExt;

use engine_server::{
    AGAIN, Config, boot_until_it_works, cli, isolate, logring_writer, privdrop, serve, starting,
};

fn healthcheck() -> ExitCode {
    // Same settings as `serve` (engine.toml, then env); reads only, changes nothing.
    let port = Config::load().map_or(8096, |c| c.port);
    let Ok(mut s) =
        TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_secs(3))
    else {
        return ExitCode::FAILURE;
    };
    let _ = s.set_read_timeout(Some(Duration::from_secs(3)));
    if s.write_all(b"GET /health HTTP/1.0\r\nHost: 127.0.0.1\r\n\r\n")
        .is_err()
    {
        return ExitCode::FAILURE;
    }
    let mut buf = [0u8; 64];
    let n = s.read(&mut buf).unwrap_or(0);
    if buf[..n].starts_with(b"HTTP/1.1 200") || buf[..n].starts_with(b"HTTP/1.0 200") {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// `backup <file>`, `admin reset-password <user> [--stdin]` and `admin add-user <name> [--admin] --stdin`.
fn tools(cmd: &str, args: &[String]) -> ExitCode {
    let cfg = match Config::load() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("swiftly-engine: {e}");
            return ExitCode::FAILURE;
        }
    };
    let done = |r: Result<String, String>| match r {
        Ok(line) => {
            println!("{line}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("swiftly-engine: {e}");
            ExitCode::FAILURE
        }
    };
    match (cmd, args.first().map(String::as_str)) {
        ("backup", Some(file)) if args.len() == 1 => {
            done(cli::backup(&cfg, std::path::Path::new(file)))
        }
        ("restore", Some(file)) if args.len() == 1 => {
            done(cli::restore(&cfg, std::path::Path::new(file)))
        }
        // Asked for on purpose: the code is what this command is for.
        ("recovery-code", None) => done(cli::recovery_code(&cfg)),
        ("recovery-code", Some("--stdin")) if args.len() == 1 => done(
            cli::read_password(&mut std::io::stdin().lock())
                .map_err(|_| "no recovery code on stdin".to_owned())
                .and_then(|c| {
                    cli::enter_recovery_code(&cfg, &c, engine_server::dbsafe::now_secs())
                }),
        ),
        ("admin", Some("reset-password")) if matches!(args.len(), 2 | 3) => {
            let from_stdin = args.get(2).is_some_and(|a| a == "--stdin");
            if args.len() == 3 && !from_stdin {
                eprintln!("usage: swiftly-engine admin reset-password <user> [--stdin]");
                return ExitCode::from(2);
            }
            let password = if from_stdin {
                match cli::read_password(&mut std::io::stdin().lock()) {
                    Ok(p) => Some(p),
                    Err(e) => {
                        eprintln!("swiftly-engine: {e}");
                        return ExitCode::FAILURE;
                    }
                }
            } else {
                None
            };
            match cli::reset_password(&cfg, &args[1], password.clone()) {
                // A password the admin typed is not printed back; a generated one is shown once.
                Ok(p) if password.is_some() => {
                    let _ = p;
                    done(Ok(format!(
                        "password of {} changed; all devices signed out",
                        args[1]
                    )))
                }
                Ok(p) => done(Ok(format!(
                    "new password for {}: {p}\nShown once; all devices of this user are signed out.",
                    args[1]
                ))),
                Err(e) => done(Err(e)),
            }
        }
        ("admin", Some("add-user")) => {
            const USAGE: &str = "usage: swiftly-engine admin add-user <name> [--admin] --stdin";
            let flags = &args[1..];
            let name = flags.iter().find(|a| !a.starts_with("--"));
            let known = flags
                .iter()
                .all(|a| a == "--admin" || a == "--stdin" || !a.starts_with("--"));
            let (admin, stdin) = (
                flags.iter().any(|a| a == "--admin"),
                flags.iter().any(|a| a == "--stdin"),
            );
            let Some(name) = name.filter(|_| known && stdin && flags.len() <= 3) else {
                eprintln!("{USAGE}");
                return ExitCode::from(2);
            };
            let password = match cli::read_password(&mut std::io::stdin().lock()) {
                Ok(p) => p,
                Err(e) => {
                    eprintln!("swiftly-engine: {e}");
                    return ExitCode::FAILURE;
                }
            };
            // The password came from stdin and is never printed.
            done(cli::add_user(&cfg, name, &password, admin).map(|()| {
                format!(
                    "user {name} created{}",
                    if admin { " (administrator)" } else { "" }
                )
            }))
        }
        ("backup", _) => {
            eprintln!("usage: swiftly-engine backup <file>");
            ExitCode::from(2)
        }
        ("restore", _) => {
            eprintln!("usage: swiftly-engine restore <file>");
            ExitCode::from(2)
        }
        ("recovery-code", _) => {
            eprintln!("usage: swiftly-engine recovery-code [--stdin]");
            ExitCode::from(2)
        }
        _ => {
            eprintln!("usage: swiftly-engine admin reset-password <user> [--stdin]");
            ExitCode::from(2)
        }
    }
}

fn main() -> ExitCode {
    let cmd = std::env::args().nth(1).unwrap_or_else(|| "serve".into());
    if cmd == "healthcheck" {
        return healthcheck();
    }
    // What an update is asked before the server restarts for it.
    if cmd == "version" {
        println!("{}", engine_server::VERSION);
        return ExitCode::SUCCESS;
    }
    if matches!(
        cmd.as_str(),
        "backup" | "restore" | "recovery-code" | "admin"
    ) {
        return tools(&cmd, &std::env::args().skip(2).collect::<Vec<_>>());
    }
    // First action of `serve`: no other thread exists yet (ARCHITECTURE.md 2.13). Fails closed.
    let notes = match privdrop::drop_privileges() {
        Ok(n) => n,
        Err(e) => {
            eprintln!("swiftly-engine: {e}");
            return ExitCode::FAILURE;
        }
    };
    match cmd.as_str() {
        "serve" => run(notes),
        other => {
            eprintln!(
                "unknown command {other}; use `serve`, `healthcheck`, `version`, `backup <file>`, `restore <file>`, `recovery-code`, `admin reset-password <user>` or `admin add-user <name> --stdin`"
            );
            ExitCode::from(2)
        }
    }
}

fn run(notes: Vec<String>) -> ExitCode {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        // Colour codes only for a terminal: the log windows of a NAS show them as `[2m`.
        .with_ansi(std::io::stdout().is_terminal())
        .with_writer(logring_writer::Tee)
        .init();
    isolate::install_panic_hook();
    for n in notes {
        tracing::info!("{n}");
    }
    let mut cfg = match Config::load() {
        Ok(c) => c,
        Err(e) => {
            tracing::error!("{e}");
            return ExitCode::FAILURE;
        }
    };
    // The first start of an update: a binary with another number would be offered for ever.
    let first_start = std::env::var("SWIFTLY_FIRST_START").ok();
    if let Some(v) = first_start.as_deref().filter(|v| {
        engine_update::version::parse(v) != engine_update::version::parse(engine_server::VERSION)
    }) {
        tracing::error!("this is {}, not the update {v}", engine_server::VERSION);
        return ExitCode::FAILURE;
    }
    cfg.first_start = first_start.is_some();
    cfg.rolled_back = std::env::var("SWIFTLY_ROLLED_BACK").ok();
    cfg.gone_back = std::env::var_os("SWIFTLY_GONE_BACK").is_some();
    cfg.database_unused = std::env::var_os("SWIFTLY_DATABASE_UNUSED").is_some();
    // The copy from before the update is still to be put back; without it this version must not run.
    let rollback = cfg
        .rolled_back
        .is_some()
        .then(|| cfg.config_dir.join("restore-pending.db"));
    // No timing-oracle fallback: without the dummy hash for unknown users the server does not start.
    if let Err(e) = engine_auth::init_dummy_hash() {
        tracing::error!("can not compute the login dummy hash, refusing to start: {e}");
        return ExitCode::FAILURE;
    }
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("engine")
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            tracing::error!("can not start the runtime: {e}");
            return ExitCode::FAILURE;
        }
    };
    let hw_cache = cfg.cache_dir.clone();
    let code = rt.block_on(async move {
        // One listener for the whole life of the server, so that no stop falls between two.
        let mut stop = match serve::StopSignal::listen() {
            Ok(s) => s,
            Err(e) => {
                tracing::error!("can not listen for the stop signal: {e}");
                return ExitCode::FAILURE;
            }
        };
        // Listen first: while the database migrates, every request is told so (503) instead
        // of the port being closed, so a client and the container healthcheck see a state.
        let listener = match serve::bind(cfg.port).await {
            Ok(l) => l,
            Err(e) => {
                tracing::error!(
                    "can not listen on port {}: {e}. Free the port or set SWIFTLY_PORT.",
                    cfg.port
                );
                return ExitCode::FAILURE;
            }
        };
        let ready: Arc<RwLock<Option<Router>>> = Arc::default();
        let front = Router::new().fallback({
            let ready = Arc::clone(&ready);
            move |req: Request<Body>| {
                let ready = Arc::clone(&ready);
                async move {
                    let now = ready.read().unwrap_or_else(|e| e.into_inner()).clone();
                    match now {
                        Some(r) => r.oneshot(req).await.into_response(),
                        None => starting::answer(&req),
                    }
                }
            }
        });
        let max_connections = cfg.max_connections;
        let port = cfg.port;
        let cache_dir = cfg.cache_dir.clone();
        // An update or its way back ends instead, its launcher tries again.
        let wait = first_start.is_none() && !rollback.as_ref().is_some_and(|p| p.exists());
        let door = Arc::new(OnceLock::new());
        let core = Arc::clone(&door);
        let boot_task = tokio::task::spawn_blocking(move || {
            boot_until_it_works(&cfg, wait.then_some(AGAIN), |app| {
                // A server that only says what is wrong has no core; the one that works sets it.
                if let Some(c) = &app.core {
                    let _ = core.set(c.clone());
                }
                *ready.write().unwrap_or_else(|e| e.into_inner()) = Some(app.router.clone());
            })
        });
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
        let limits = serve::Limits {
            max_connections,
            ..serve::Limits::default()
        };
        let server = tokio::spawn(serve::serve_at(listener, front, limits, door, async {
            let _ = stop_rx.await;
        }));
        let app = tokio::select! {
            r = boot_task => match r {
                Ok(a) => Some(a),
                Err(e) => {
                    tracing::error!("start-up failed: {e}");
                    let _ = stop_tx.send(());
                    let _ = server.await;
                    return ExitCode::FAILURE;
                }
            },
            () = stop.asked() => None,
        };
        let Some(app) = app else {
            // Stopped while still starting: nothing is half-written (migrations are transactions).
            tracing::info!("shutting down before start-up finished");
            // The start goes on for a moment: it must not begin the test of the graphics card now, or
            // the next start takes the cut-off test for a crash.
            engine_ffmpeg::hw::ending(&cache_dir);
            let _ = stop_tx.send(());
            let _ = server.await;
            return ExitCode::SUCCESS;
        };
        if !app.works() && (first_start.is_some() || rollback.is_some_and(|p| p.exists())) {
            // Not a server that answers 503 for ever: the launcher goes back to the old version,
            // or puts the copy there again.
            tracing::error!("this start of the update or its way back failed, ending");
            let _ = stop_tx.send(());
            let _ = tokio::time::timeout(Duration::from_secs(3), server).await;
            app.close();
            return if app.trouble_passes() {
                ExitCode::from(engine_update::launcher::EXIT_POSTPONED)
            } else {
                ExitCode::FAILURE
            };
        }
        app.start_background();
        let (https_stop, https_stopped) = tokio::sync::watch::channel(false);
        let https = app.outside().map(|o| {
            tokio::spawn(Arc::clone(o).run(app.router.clone(), limits, https_stopped))
        });
        tracing::info!(
            port,
            boot_ms = app.boot_time.as_millis() as u64,
            "swiftly-engine {} is ready: open http://<address of this computer>:{port} in a browser (or the port you gave the container)",
            engine_server::VERSION
        );
        if app.works() {
            engine_server::selfupdate::mark_ready();
        }
        stop.asked().await;
        tracing::info!("shutting down");
        engine_ffmpeg::hw::ending(&cache_dir);
        let _ = stop_tx.send(());
        let _ = https_stop.send(true);
        // An open socket or stream must not hold the drain forever: `docker stop` kills after 10 s,
        // and a killed engine never checkpoints or closes its database.
        if tokio::time::timeout(Duration::from_secs(3), server)
            .await
            .is_err()
        {
            tracing::warn!("open connections did not close in 3 s; closing the database anyway");
        }
        if let Some(t) = https {
            let _ = tokio::time::timeout(Duration::from_secs(1), t).await;
        }
        app.close();
        app.hand_over();
        ExitCode::SUCCESS
    });
    // Every other way out of here, too, before the threads of a running card test are cut off.
    engine_ffmpeg::hw::ending(&hw_cache);
    rt.shutdown_timeout(Duration::from_secs(5));
    code
}
