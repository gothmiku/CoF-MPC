//! Build script for the Tauri shell.
//!
//! `tauri::generate_context!` embeds `ui/dist` at compile time, so the frontend
//! bundle has to exist before this crate is compiled. The Tauri CLI runs
//! `build.beforeBuildCommand` for that, but `tauri-build` never reads that
//! setting (checked against tauri-build 2.7.4), so a plain `cargo build` or
//! `cargo run` can compile a binary with no frontend in it. This script runs the
//! Vite build itself, and only when the UI sources changed, so the normal
//! workflow is one command: `cargo run -p gs-app`.

use std::path::{Path, PathBuf};
use std::process::Command;

/// UI inputs that make the bundle stale. `ui/dist` is deliberately absent:
/// writing it from here would retrigger this script forever.
const WATCHED: [&str; 5] = [
    "src",
    "index.html",
    "package.json",
    "vite.config.ts",
    "tsconfig.json",
];

fn main() {
    let ui = manifest_dir().join("ui");
    for input in WATCHED {
        println!("cargo:rerun-if-changed={}", ui.join(input).display());
    }
    println!("cargo:rerun-if-changed=tauri.conf.json");

    build_frontend(&ui);
    tauri_build::build();
}

/// Rebuilds `ui/dist` unless an escape hatch says otherwise.
fn build_frontend(ui: &Path) {
    if !ui.is_dir() {
        println!(
            "cargo:warning={} does not exist; leaving the bundle alone",
            ui.display()
        );
        return;
    }
    if std::env::var_os("GS_SKIP_UI_BUILD").is_some() {
        println!("cargo:warning=GS_SKIP_UI_BUILD is set; using ui/dist exactly as it is");
        return;
    }

    let dependencies = ui.join("node_modules");
    let bundle = ui.join("dist").join("index.html");
    if !dependencies.is_dir() {
        if bundle.is_file() {
            // Never reach for the network behind the user's back: a working
            // bundle from an earlier checkout is good enough to compile.
            println!(
                "cargo:warning=ui/node_modules is missing, so ui/dist was not rebuilt; run `npm ci` in crates/gs-app/ui to refresh it"
            );
            return;
        }
        // A fresh checkout has neither dependencies nor a bundle, and the
        // alternative is a binary with no UI in it at all. `npm ci` (not
        // `npm install`) so the build follows package-lock.json exactly.
        run_npm(ui, &["ci", "--no-audit", "--no-fund"]);
    }
    run_npm(ui, &["run", "build"]);
}

/// Runs npm inside the UI directory and fails the build with an actionable
/// message instead of a bare exit status.
fn run_npm(ui: &Path, args: &[&str]) {
    println!(
        "cargo:warning=running `npm {}` in {}",
        args.join(" "),
        ui.display()
    );
    let mut command = if cfg!(windows) {
        // `npm` on Windows is `npm.cmd`, which CreateProcess will not start
        // without the command interpreter.
        let mut command = Command::new("cmd");
        command.arg("/c").arg("npm.cmd");
        command
    } else {
        Command::new("npm")
    };
    let status = match command.args(args).current_dir(ui).status() {
        Ok(status) => status,
        Err(error) => panic!(
            "could not run npm ({error}); install Node.js, or set GS_SKIP_UI_BUILD=1 to use the existing ui/dist"
        ),
    };
    if !status.success() {
        panic!(
            "`npm {}` failed with {status} in {}; fix the frontend build, or set GS_SKIP_UI_BUILD=1 to use the existing ui/dist",
            args.join(" "),
            ui.display()
        );
    }
}

fn manifest_dir() -> PathBuf {
    match std::env::var_os("CARGO_MANIFEST_DIR") {
        Some(directory) => PathBuf::from(directory),
        // Cargo always sets this; the fallback keeps the script runnable by hand.
        None => PathBuf::from("."),
    }
}
