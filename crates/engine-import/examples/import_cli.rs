//! Developer tool: `import_cli <engine.db> <jellyfin.db copy> dry|real [from=to ...]` prints the report as JSON.
//! Over HTTP: `IMPORT_TOKEN=<admin token> import_cli <engine.db> api:jellyfin|api:emby <url> dry|real [from=to ...]`
//! (the token comes from the environment, never from the arguments).
//! Plex: `import_cli <engine.db> plexdb:<copy of com.plexapp.plugins.library.db> dry|real [from=to ...]`, or
//! `IMPORT_TOKEN=<owner token> import_cli <engine.db> api:plex <url> dry|real [from=to ...]`
//! (env `PLEX_TV=1` also reads home users through plex.tv, `PLEX_PINS=name=pin,name=pin`, `FAV_FROM_RATING=1`).
//! Works on COPIES only; the product route is `POST /swiftly/v1/admin/import/jellyfin`.
#![allow(clippy::print_stdout, clippy::print_stderr)]

use std::path::Path;

use engine_db::{DbOptions, Store};
use engine_import::{
    Flavor, HttpReader, Options, PlexDbReader, PlexReader, PlexTv, run, run_source,
};

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 4 || (a[2].starts_with("api:") && a.len() < 5) {
        eprintln!("usage: import_cli <engine.db> <jellyfin.db> dry|real [from=to ...]");
        std::process::exit(2);
    }
    let store = match Store::open(Path::new(&a[1]), DbOptions::default()) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("cannot open the engine database: {e}");
            std::process::exit(1);
        }
    };
    let api = a[2].strip_prefix("api:");
    let skip = if api.is_some() { 5 } else { 4 };
    let mode = if api.is_some() { &a[4] } else { &a[3] };
    let path_maps = a[skip.min(a.len())..]
        .iter()
        .filter_map(|m| m.split_once('='))
        .map(|(f, t)| (f.to_owned(), t.to_owned()))
        .collect();
    let opts = Options {
        path_maps,
        dry_run: mode != "real",
    };
    let fav = std::env::var("FAV_FROM_RATING").is_ok_and(|v| v == "1");
    let result = match api {
        Some("plex") => {
            let token = std::env::var("IMPORT_TOKEN").unwrap_or_default();
            let mut r = PlexReader::new(a[3].clone(), token).favourites_from_ratings(fav);
            if std::env::var("PLEX_TV").is_ok_and(|v| v == "1") {
                let mut tv = PlexTv::new();
                for p in std::env::var("PLEX_PINS").unwrap_or_default().split(',') {
                    if let Some((n, pin)) = p.split_once('=') {
                        tv = tv.pin(n, pin);
                    }
                }
                r = r.with_plex_tv(tv);
            }
            run_source(&store, &r, &opts, None)
        }
        Some(kind) => {
            let flavor = if kind == "emby" {
                Flavor::Emby
            } else {
                Flavor::Jellyfin
            };
            let token = std::env::var("IMPORT_TOKEN").unwrap_or_default();
            run_source(
                &store,
                &HttpReader::new(flavor, a[3].clone(), token),
                &opts,
                None,
            )
        }
        None => match a[2].strip_prefix("plexdb:") {
            Some(p) => run_source(
                &store,
                &PlexDbReader::new(p).favourites_from_ratings(fav),
                &opts,
                None,
            ),
            None => run(&store, Path::new(&a[2]), &opts),
        },
    };
    match result {
        Ok(r) => println!("{}", serde_json::to_string_pretty(&r).unwrap_or_default()),
        Err(e) => {
            eprintln!("import failed: {e}");
            std::process::exit(1);
        }
    }
}
