//! Embeds the dashboard's built files for the loopback server.
//!
//! With the `server` feature, this looks for the output of `pnpm build` in
//! `web/build` at the repository root (or in `$KILLJOY_WEB_BUILD`) and writes
//! `$OUT_DIR/web_assets.rs`, a table of every file with its content type.
//! When nothing has been built, the table is empty and the loopback server
//! answers the dashboard's paths with a page saying how to build it, so a
//! clean clone still compiles and the API itself still works.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

fn main() {
    println!("cargo:rerun-if-env-changed=KILLJOY_WEB_BUILD");
    println!("cargo:rerun-if-env-changed=CARGO_FEATURE_SERVER");
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
    let manifest = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets it"));
    let dir = std::env::var_os("KILLJOY_WEB_BUILD")
        .map(PathBuf::from)
        .unwrap_or_else(|| manifest.join("../../web/build"));
    // Rebuild when the build appears, disappears or changes.
    println!("cargo:rerun-if-changed={}", dir.display());

    let mut files = Vec::new();
    if std::env::var_os("CARGO_FEATURE_SERVER").is_some() && dir.join("index.html").is_file() {
        collect(&dir, &dir, &mut files);
    }
    files.sort();

    let mut code = String::from("&[\n");
    for (path, file) in &files {
        println!("cargo:rerun-if-changed={}", file.display());
        let _ = writeln!(
            code,
            "    crate::tcp::Asset {{ path: {path:?}, body: include_bytes!({file:?}), content_type: {ct:?} }},",
            file = file.display().to_string(),
            ct = content_type(path),
        );
    }
    code.push(']');
    std::fs::write(out.join("web_assets.rs"), code).expect("can write to OUT_DIR");
}

fn collect(root: &Path, dir: &Path, files: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect(root, &path, files);
        } else if let Ok(relative) = path.strip_prefix(root) {
            let url = format!(
                "/{}",
                relative
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy())
                    .collect::<Vec<_>>()
                    .join("/")
            );
            let absolute = std::fs::canonicalize(&path).unwrap_or(path);
            files.push((url, absolute));
        }
    }
}

fn content_type(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "map" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}
