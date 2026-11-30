//! The `bench/RESULTS.md` writer (ARCHITECTURE.md 1 and 6: "measure, don't claim"). One row per
//! measurement, appended, never rewritten; the table header is written once.

use std::io::{self, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};

pub const HEADER: &str = "\
# Bench results

One row per measurement, appended by `engine-bench run`. Thresholds come from ARCHITECTURE.md section 1.

| date (UTC) | commit | machine | size | scenario | metric | value | p50 | p95 | limit | status |
|---|---|---|---|---|---|---|---|---|---|---|
";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Status {
    /// Measured and within the limit.
    Pass,
    /// Measured and over the limit (the build goes red).
    Fail,
    /// Not measured yet (the measurement arrives with a later milestone).
    Pending,
}

impl Status {
    fn label(&self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::Fail => "FAIL",
            Self::Pending => "pending",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Row {
    pub date: String,
    pub commit: String,
    pub machine: String,
    pub size: String,
    pub scenario: String,
    pub metric: String,
    pub value: Option<f64>,
    pub unit: String,
    pub p50: Option<f64>,
    pub p95: Option<f64>,
    /// The threshold as text, for example `<= 10 s`.
    pub limit: String,
    pub status: Status,
}

fn num(v: Option<f64>, unit: &str) -> String {
    match v {
        Some(v) => format!("{v:.1} {unit}").trim().to_owned(),
        None => "-".to_owned(),
    }
}

/// One table line, ending in a newline. `|` in text cells is escaped so a cell never splits.
pub fn render_row(row: &Row) -> String {
    let esc = |s: &str| s.replace('|', "\\|");
    format!(
        "| {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} |\n",
        esc(&row.date),
        esc(&row.commit),
        esc(&row.machine),
        esc(&row.size),
        esc(&row.scenario),
        esc(&row.metric),
        num(row.value, &row.unit),
        num(row.p50, &row.unit),
        num(row.p95, &row.unit),
        esc(&row.limit),
        row.status.label(),
    )
}

/// Append rows to `path`, creating the file with the header when it does not exist yet.
pub fn append(path: &Path, rows: &[Row]) -> io::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    let new = !path.exists();
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    if new {
        file.write_all(HEADER.as_bytes())?;
    }
    for row in rows {
        file.write_all(render_row(row).as_bytes())?;
    }
    Ok(())
}

/// The measurements of ARCHITECTURE.md section 1 that `engine-bench run` will produce, with their
/// limits. Until M1 every one is `Pending`.
pub fn planned_scenarios() -> Vec<(&'static str, &'static str, &'static str, &'static str)> {
    // (scenario, metric, unit, limit)
    vec![
        ("start", "exec to first 200", "ms", "p95 <= 1000 ms"),
        ("scan", "searchable", "s", "<= 10 s local"),
        ("scan", "done (incl. tier 1)", "s", "<= 60 s local"),
        ("rescan", "nothing changed", "s", "<= 2 s local"),
        ("rescan", "one new folder", "s", "<= 1 s local"),
        ("ram", "idle RSS", "MB", "<= 80 MB"),
        ("ram", "scan peak RSS", "MB", "<= 250 MB"),
        ("api", "GET /Items?limit=100", "ms", "p99 < 50 ms"),
        ("api", "search (FTS)", "ms", "p99 < 30 ms"),
        (
            "writes",
            "interactive write during scan",
            "ms",
            "p99 < 100 ms",
        ),
    ]
}

/// Days since 1970-01-01 to a civil date (Howard Hinnant's algorithm).
pub fn utc_date(unix_secs: u64) -> String {
    let z = (unix_secs / 86_400) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}")
}
