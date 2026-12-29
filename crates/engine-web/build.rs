//! `dist/` holds the output of `npm run build` in `web/`. A checkout that has not built the web
//! UI yet still compiles: a one-line placeholder page stands in for it.

use std::path::Path;

fn main() {
    println!("cargo:rerun-if-changed=dist");
    let dist = Path::new("dist");
    let index = dist.join("index.html");
    if index.exists() {
        return;
    }
    let _ = std::fs::create_dir_all(dist);
    let _ = std::fs::write(
        index,
        "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\"><title>Swiftly</title>\
         <body>The web interface is not built in this binary. Run `npm run build` in web/.</body></html>",
    );
}
