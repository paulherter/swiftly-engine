//! `engine-bench gen --size 10k|100k --seed N --out DIR` and `engine-bench run` (stub for M1).

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use engine_bench::generate::{self, GenConfig, Size};
use engine_bench::results::{self, Row, Status};

const USAGE: &str = "\
usage:
  engine-bench gen --size 10k|100k [--seed N] --out DIR [--template-dir DIR]
  engine-bench templates --out DIR   (needs ffmpeg; makes template.{mkv,mp4,avi,flac,mp3})
  engine-bench api --addr HOST:PORT --user NAME --password PW --commit HASH [--size 10k] [--requests 300] [--out FILE]
  engine-bench run --size 10k|100k [--results FILE] [--commit HASH] [--machine NAME]
";

fn flag(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

fn size(args: &[String]) -> Result<Size, String> {
    flag(args, "--size").ok_or("missing --size")?.parse()
}

fn gen_cmd(args: &[String]) -> Result<(), String> {
    let size = size(args)?;
    let seed: u64 = match flag(args, "--seed") {
        Some(s) => s.parse().map_err(|_| format!("bad --seed `{s}`"))?,
        None => 1,
    };
    let out = PathBuf::from(flag(args, "--out").ok_or("missing --out")?);
    let started = Instant::now();
    let plan = generate::plan(GenConfig { size, seed });
    let template_dir = flag(args, "--template-dir").map(PathBuf::from);
    generate::write_with(&plan, &out, template_dir.as_deref()).map_err(|e| e.to_string())?;
    let c = &plan.manifest.counts;
    println!(
        "generated {} (seed {seed}) in {:.1} s: {} titles ({} movies, {} episodes of {} series), {} tracks, {} files, {} dirs, tree hash {}",
        size.label(),
        started.elapsed().as_secs_f64(),
        c.titles,
        c.movies,
        c.episodes,
        c.series,
        c.music_tracks,
        c.files,
        c.dirs,
        plan.manifest.tree_hash,
    );
    Ok(())
}

fn templates_cmd(args: &[String]) -> Result<(), String> {
    let out = PathBuf::from(flag(args, "--out").ok_or("missing --out")?);
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    let video = [
        "-f",
        "lavfi",
        "-i",
        "testsrc=duration=3:size=320x240:rate=24",
        "-f",
        "lavfi",
        "-i",
        "sine=frequency=440:duration=3",
    ];
    let jobs: [(&str, &[&str], &[&str]); 5] = [
        (
            "mkv",
            &video,
            &[
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
                "-shortest",
            ],
        ),
        (
            "mp4",
            &video,
            &[
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
                "-shortest",
                "-movflags",
                "+faststart",
            ],
        ),
        (
            "avi",
            &video,
            &["-c:v", "mpeg4", "-c:a", "mp3", "-shortest"],
        ),
        (
            "flac",
            &["-f", "lavfi", "-i", "sine=frequency=440:duration=3"],
            &["-c:a", "flac"],
        ),
        (
            "mp3",
            &["-f", "lavfi", "-i", "sine=frequency=440:duration=3"],
            &["-c:a", "libmp3lame"],
        ),
    ];
    for (ext, input, codec) in jobs {
        let target = out.join(format!("template.{ext}"));
        let _ = std::fs::remove_file(&target);
        let status = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-y"])
            .args(input)
            .args(codec)
            .arg(&target)
            .status()
            .map_err(|e| format!("ffmpeg: {e}"))?;
        if !status.success() {
            return Err(format!("ffmpeg failed for {ext}"));
        }
        println!("made {}", target.display());
    }
    Ok(())
}

fn run_cmd(args: &[String]) -> Result<(), String> {
    let size = size(args)?;
    let path = PathBuf::from(flag(args, "--results").unwrap_or_else(|| "bench/RESULTS.md".into()));
    let commit = flag(args, "--commit")
        .or_else(|| std::env::var("ENGINE_BENCH_COMMIT").ok())
        .unwrap_or_else(|| "unknown".into());
    let machine = flag(args, "--machine")
        .or_else(|| std::env::var("ENGINE_BENCH_MACHINE").ok())
        .or_else(|| {
            std::fs::read_to_string("/etc/hostname")
                .ok()
                .map(|s| s.trim().to_owned())
        })
        .unwrap_or_else(|| "unknown".into());
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let date = results::utc_date(secs);
    let rows: Vec<Row> = results::planned_scenarios()
        .into_iter()
        .map(|(scenario, metric, unit, limit)| Row {
            date: date.clone(),
            commit: commit.clone(),
            machine: machine.clone(),
            size: size.label().to_owned(),
            scenario: scenario.to_owned(),
            metric: metric.to_owned(),
            value: None,
            unit: unit.to_owned(),
            p50: None,
            p95: None,
            limit: limit.to_owned(),
            status: Status::Pending,
        })
        .collect();
    results::append(&path, &rows).map_err(|e| e.to_string())?;
    println!(
        "wrote {} pending rows to {} (measurements arrive with M1)",
        rows.len(),
        path.display()
    );
    Ok(())
}

fn api_cmd(args: &[String]) -> Result<(), String> {
    use engine_bench::api;
    use std::net::ToSocketAddrs;
    let addr = flag(args, "--addr")
        .unwrap_or_else(|| "127.0.0.1:8096".into())
        .to_socket_addrs()
        .map_err(|e| e.to_string())?
        .next()
        .ok_or("bad --addr")?;
    let user = flag(args, "--user").ok_or("missing --user")?;
    let pw = flag(args, "--password").ok_or("missing --password")?;
    let commit = flag(args, "--commit").ok_or("missing --commit")?;
    let size = flag(args, "--size").unwrap_or_else(|| "10k".into());
    let requests: usize =
        flag(args, "--requests").map_or(Ok(300), |s| s.parse().map_err(|_| "bad --requests"))?;
    let machine = flag(args, "--machine")
        .or_else(|| {
            std::fs::read_to_string("/etc/hostname")
                .ok()
                .map(|s| s.trim().to_owned())
        })
        .unwrap_or_else(|| "unknown".into());
    let body = serde_json::json!({"Username": user, "Pw": pw}).to_string();
    let (st, resp) = api::http(addr, "POST", "/Users/AuthenticateByName", None, Some(&body))?;
    if st != 200 {
        return Err(format!("sign-in answered {st}"));
    }
    let v: serde_json::Value = serde_json::from_slice(&resp).map_err(|e| e.to_string())?;
    let token = v["AccessToken"].as_str().ok_or("no token")?.to_owned();
    let uid = v["User"]["Id"].as_str().ok_or("no user id")?.to_owned();
    let terms =
        flag(args, "--terms").unwrap_or_else(|| "the,dark,love,star,night,man,war,home".into());
    let search: Vec<String> = terms
        .split(',')
        .map(|t| format!("/Search/Hints?userId={uid}&searchTerm={t}&limit=20"))
        .collect();
    let calls: [(&str, Vec<String>, Option<f64>); 4] = [
        (
            "Items (50 movies)",
            vec![format!(
                "/Users/{uid}/Items?Recursive=true&IncludeItemTypes=Movie&SortBy=SortName&Limit=50&Fields=Overview"
            )],
            None,
        ),
        (
            "Items/Latest (20)",
            vec![format!("/Users/{uid}/Items/Latest?Limit=20")],
            Some(50.0),
        ),
        (
            "Items/Latest (20, grouped off)",
            vec![format!(
                "/Users/{uid}/Items/Latest?Limit=20&GroupItems=false"
            )],
            None,
        ),
        ("Search/Hints (20)", search, Some(30.0)),
    ];
    let mut series = Vec::new();
    for (name, paths, limit) in calls {
        let s = api::measure(addr, &token, name, &paths, limit, 20, requests)?;
        println!(
            "{name}: p50 {:.1} p95 {:.1} p99 {:.1} ms, {} items",
            s.p50(),
            s.p95(),
            s.p99(),
            s.answered
        );
        series.push(s);
    }
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let text = api::render(&commit, &machine, &results::utc_date(secs), &size, &series);
    let out =
        PathBuf::from(flag(args, "--out").unwrap_or_else(|| format!("bench/results/{commit}.md")));
    if let Some(p) = out.parent() {
        std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
    }
    std::fs::write(&out, text).map_err(|e| e.to_string())?;
    println!("wrote {}", out.display());
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("gen") => gen_cmd(&args[1..]),
        Some("templates") => templates_cmd(&args[1..]),
        Some("api") => api_cmd(&args[1..]),
        Some("run") => run_cmd(&args[1..]),
        _ => Err("missing command".to_owned()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("engine-bench: {e}\n{USAGE}");
            ExitCode::from(2)
        }
    }
}
