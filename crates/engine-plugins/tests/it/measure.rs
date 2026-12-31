//! What the largest files that are still taken cost to translate. By hand, one process each:
//! `PLUGINS_MEASURE=1 cargo nextest run --release -p engine-plugins --no-capture measure`.
//! `PLUGINS_KEEP=<folder>` keeps the files; an event of them runs until it is cut off.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use engine_plugins::host::Runtime;

use crate::common::{manifest, module};

fn memory() -> u64 {
    let ps = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .unwrap();
    String::from_utf8_lossy(&ps.stdout).trim().parse().unwrap()
}

/// `count` functions with `locals` variables more; the body is `head`, `size` times `one`, `tail`.
fn cost(name: &str, count: usize, locals: usize, body: &str) {
    let more = "i32 ".repeat(locals);
    let all: String = (0..count)
        .map(|n| {
            format!("(func $f{n} (param $a i32) (result i32) (local $b i32) (local {more}) {body} local.get $b)")
        })
        .collect();
    let wasm = module(&manifest(), &all, 1, "(loop $l (br $l)) (i32.const 0)");
    if let Some(dir) = std::env::var_os("PLUGINS_KEEP") {
        std::fs::write(
            std::path::Path::new(&dir).join(format!("{name}.wasm")),
            &wasm,
        )
        .unwrap();
    }
    drop(all);
    let rt = Runtime::new(false).unwrap();
    let (before, peak, done) = (memory(), AtomicU64::new(0), AtomicBool::new(false));
    let (taken, took) = std::thread::scope(|s| {
        s.spawn(|| {
            while !done.load(Ordering::SeqCst) {
                peak.fetch_max(memory(), Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        let from = Instant::now();
        let r = rt.compile(&wasm).map(|_| ());
        let took = from.elapsed();
        done.store(true, Ordering::SeqCst);
        (r, took)
    });
    println!(
        "COST {name}: {} KiB, {taken:?}, {} ms, {} MiB more at the peak",
        wasm.len() / 1024,
        took.as_millis(),
        peak.into_inner().saturating_sub(before) / 1024
    );
}

const ADD: &str = "local.get $a local.get $b i32.add local.set $a ";
const LOAD: &str = "local.get $a local.get $b i32.load i32.store ";
const PEEK: &str = "local.get $a i32.load drop ";
const FAR: &str = "local.get $a i32.load offset=100000 drop ";
const DIVIDE: &str = "local.get $b local.get $a i32.div_u local.set $b ";
const CALL: &str = "local.get $a call $f0 local.set $a ";
const IF: &str = "local.get $a if local.get $b local.get $a i32.mul local.set $b end ";

/// Loops inside each other, and every variable changes in the innermost.
fn nest(loops: usize, locals: usize) -> String {
    let set: String = (2..locals + 2)
        .map(|n| format!("local.get {n} i32.const 1 i32.add local.set {n} "))
        .collect();
    let end = "local.get $a br_if 0 end ".repeat(loops);
    format!("{}{set}{end}", "loop ".repeat(loops))
}

/// Everything lies on the stack while `branches` pass by.
fn pile(deep: usize, branches: usize) -> String {
    let push = "local.get $a ".repeat(deep);
    let add = "i32.add ".repeat(deep - 1);
    let fork = "local.get $a if local.get $a local.set $b end ".repeat(branches);
    format!("{push}{fork}{add} local.set $b ")
}

/// Every variable is set before `one` comes `times` times, and read after it.
fn across(locals: usize, times: usize, one: &str) -> String {
    let set: String = (2..locals + 2)
        .map(|n| format!("local.get $a i32.const {n} i32.add local.set {n} "))
        .collect();
    let get: String = (2..locals + 2)
        .map(|n| format!("local.get {n} local.get $b i32.add local.set $b "))
        .collect();
    format!("{set}{}{get}", one.repeat(times))
}

macro_rules! costs {
    ($($name:ident: $count:expr, $locals:expr, $body:expr;)*) => {$(
        #[test]
        fn $name() { if std::env::var_os("PLUGINS_MEASURE").is_some() { cost(stringify!($name), $count, $locals, &$body); } }
    )*};
}

costs! {
    measure_large_add: 16, 0, ADD.repeat(8_900);
    measure_large_load: 15, 0, LOAD.repeat(6_300);
    measure_large_call: 14, 0, CALL.repeat(3_700);
    measure_large_if: 14, 0, IF.repeat(3_700);
    measure_many_small: 4_900, 0, ADD.repeat(25);
    measure_many_calls: 4_900, 0, CALL.repeat(8);
    measure_many_locals: 100, 940, ADD.repeat(100);
    measure_nest_even: 14, 170, nest(210, 170);
    measure_nest_deep: 14, 40, nest(500, 40);
    measure_nest_wide: 14, 940, nest(48, 940);
    measure_divide_few: 14, 1, across(1, 1_850, DIVIDE);
    measure_divide_wide: 14, 900, across(900, 100, DIVIDE);
    // Half as many functions, each at its own limit.
    measure_two_nest_even: 7, 170, nest(420, 170);
    measure_two_nest_deep: 7, 40, nest(950, 40);
    measure_two_nest_wide: 7, 940, nest(94, 940);
    measure_two_peek_few: 7, 1, across(1, 3_600, PEEK);
    measure_two_peek_even: 7, 170, across(170, 870, PEEK);
    measure_two_peek_wide: 7, 900, across(900, 200, PEEK);
    measure_two_load_few: 7, 0, LOAD.repeat(1_800);
    measure_two_divide_few: 7, 1, across(1, 3_600, DIVIDE);
    measure_two_pile_even: 7, 0, pile(400, 840);
    // Only without the count of loads.
    measure_peek_refused: 16, 900, across(900, 8_000, PEEK);
    measure_peek_few: 15, 1, across(1, 1_850, PEEK);
    measure_peek_even: 15, 170, across(170, 440, PEEK);
    measure_peek_wide: 15, 900, across(900, 100, PEEK);
    measure_far_even: 15, 170, across(170, 220, FAR);
    measure_load_few: 15, 0, LOAD.repeat(900);
    measure_pile_even: 14, 0, pile(400, 420);
    measure_pile_deep: 14, 0, pile(2_000, 90);
}
