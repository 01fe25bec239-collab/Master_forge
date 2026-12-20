#![forbid(unsafe_code)]
//! Build checks of this repository.
//!
//! `cargo xtask ci`     everything below, offline
//! `cargo xtask rules`  format and the edge table (one system is enough)
//! `cargo xtask test`   build and tests (run on every system)
//! `cargo xtask edges`  the edge table and the licence ban only
//!
//! Exit code 0 means yes. Otherwise every reason is printed and the exit code is 1.
//! This never starts a gate, a training run or a timed test.

mod edges;

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let root = workspace_root();
    let result = match args.first().map(String::as_str) {
        Some("ci") => ci(&root),
        Some("rules") => rules(&root),
        Some("test") => test(&root),
        Some("edges") => edges_step(&root),
        _ => Err(vec![
            "usage: cargo xtask ci | rules | test | edges".to_string(),
        ]),
    };
    match result {
        Ok(()) => {
            println!("xtask: yes");
            ExitCode::SUCCESS
        }
        Err(reasons) => {
            eprintln!("xtask: no, {} reason(s):", reasons.len());
            for r in reasons {
                eprintln!("  - {r}");
            }
            ExitCode::FAILURE
        }
    }
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("xtask lives in tools/xtask")
        .to_path_buf()
}

fn cargo(root: &Path) -> Command {
    let mut c = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()));
    // A separate target folder: Windows cannot replace the running xtask program.
    c.current_dir(root)
        .env("CARGO_NET_OFFLINE", "true")
        .env("CARGO_TARGET_DIR", root.join("target").join("xtask-checks"));
    c
}

fn run(root: &Path, name: &str, args: &[&str]) -> Result<(), Vec<String>> {
    println!("xtask: {name}: cargo {}", args.join(" "));
    match cargo(root).args(args).status() {
        Ok(s) if s.success() => Ok(()),
        Ok(s) => Err(vec![format!("{name} failed ({s}); see the output above")]),
        Err(e) => Err(vec![format!("{name} could not start cargo: {e}")]),
    }
}

fn ci(root: &Path) -> Result<(), Vec<String>> {
    run(root, "format", &["fmt", "--all", "--", "--check"])?;
    test(root)?;
    edges_step(root)
}

fn rules(root: &Path) -> Result<(), Vec<String>> {
    run(root, "format", &["fmt", "--all", "--", "--check"])?;
    edges_step(root)
}

fn test(root: &Path) -> Result<(), Vec<String>> {
    run(
        root,
        "build",
        &[
            "build",
            "--workspace",
            "--all-targets",
            "--offline",
            "--locked",
        ],
    )?;
    run(
        root,
        "tests",
        &["test", "--workspace", "--offline", "--locked"],
    )
}

fn host_target() -> Result<String, Vec<String>> {
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
    let out = Command::new(rustc)
        .arg("-vV")
        .output()
        .map_err(|e| vec![format!("edges could not start rustc: {e}")])?;
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .find_map(|l| l.strip_prefix("host: ").map(str::to_string))
        .ok_or_else(|| vec!["rustc -vV named no host target".to_string()])
}

fn edges_step(root: &Path) -> Result<(), Vec<String>> {
    // The graph is checked for the target that is built here. Each further release
    // target is added as its own run when it exists.
    let target = host_target()?;
    println!(
        "xtask: edges: cargo metadata --format-version 1 --all-features --offline --locked --filter-platform {target}"
    );
    let out = cargo(root)
        .args([
            "metadata",
            "--format-version",
            "1",
            "--all-features",
            "--offline",
            "--locked",
            "--filter-platform",
            &target,
        ])
        .output()
        .map_err(|e| vec![format!("edges could not start cargo metadata: {e}")])?;
    if !out.status.success() {
        return Err(vec![format!(
            "cargo metadata failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )]);
    }
    let meta: serde_json::Value = serde_json::from_slice(&out.stdout)
        .map_err(|e| vec![format!("cargo metadata gave unreadable output: {e}")])?;
    let table_path = root.join("tools/xtask/edges.toml");
    let text = std::fs::read_to_string(&table_path)
        .map_err(|e| vec![format!("cannot read {}: {e}", table_path.display())])?;
    let table = edges::Table::parse(&text).map_err(|e| vec![e])?;
    let mut reasons = edges::check_graph(&meta, &table);
    reasons.extend(edges::check_modules(&table, &|rel| {
        edges::read_rust_files(&root.join(rel))
    }));
    if reasons.is_empty() {
        Ok(())
    } else {
        Err(reasons)
    }
}
