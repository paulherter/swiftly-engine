//! `engine-bench gen --size 10k|100k --seed N --out DIR` and `engine-bench run` (stub for M1).

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use engine_bench::generate::{self, GenConfig, Size};
use engine_bench::results::{self, Row, Status};

const USAGE: &str = "\
usage:
  engine-bench gen --size 10k|100k [--seed N] --out DIR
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
    generate::write(&plan, &out).map_err(|e| e.to_string())?;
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

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("gen") => gen_cmd(&args[1..]),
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
