#![forbid(unsafe_code)]
//! Build checks of this repository.
//!
//! `cargo xtask ci`     format, edges, licences, lints, build and tests, offline
//! `cargo xtask edges`  resolved dependencies, emitted code and compile probes
//! `cargo xtask licences`  source and third-party use checks
//! `cargo xtask wire`  check regeneration separately using protoc
//!
//! Exit code 0 means yes. Otherwise every reason is printed and the exit code is 1.
//! This never starts a gate, a training run or a timed test.

mod compile;
mod edges;
mod licences;
mod wire;

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

fn main() -> ExitCode {
    if std::env::var_os("MF_CHECK_UNIT").is_some() {
        return compile::wrapper();
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let root = workspace_root();
    let names: Vec<_> = args.iter().map(String::as_str).collect();
    let result=match names.as_slice() {
        ["wire"]|["wire","--write"]=>wire::run(&root,names.len()==2).map_err(|e|vec![e.to_string()]),
        ["ci"]=>ci(&root),
        ["edges"]=>edges_step(&root),
        ["licences"]=>metadata(&root).and_then(|(_,meta)| licences::check(&root,&meta)),
        _=>Err(vec!["usage: cargo xtask ci | cargo xtask edges | cargo xtask licences | cargo xtask wire [--write]".into()])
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
    c.current_dir(root).env("CARGO_NET_OFFLINE", "true");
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
    let (target, meta) = metadata(root)?;
    println!("xtask: licences: verify source, notices and use");
    licences::check(root, &meta)?;
    println!("xtask: edges: verify graph, build all targets and run compiler probes");
    check_edges(root, &target, &meta)?;
    run(
        root,
        "lints",
        &[
            "clippy",
            "--workspace",
            "--all-targets",
            "--offline",
            "--locked",
            "--",
            "-D",
            "warnings",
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

fn metadata(root: &Path) -> Result<(String, serde_json::Value), Vec<String>> {
    // The graph is checked for the target that is built here. Each further release
    // target is added as its own run when it exists.
    let target = host_target()?;
    println!(
        "xtask: graph: cargo metadata --format-version 1 --all-features --offline --locked --filter-platform {target}"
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
    Ok((target, meta))
}
fn edges_step(root: &Path) -> Result<(), Vec<String>> {
    let (target, meta) = metadata(root)?;
    check_edges(root, &target, &meta)
}
fn check_edges(root: &Path, target: &str, meta: &serde_json::Value) -> Result<(), Vec<String>> {
    let table_path = root.join("tools/xtask/edges.toml");
    let text = std::fs::read_to_string(&table_path)
        .map_err(|e| vec![format!("cannot read {}: {e}", table_path.display())])?;
    let table = edges::Table::parse(&text).map_err(|e| vec![e])?;
    let mut reasons = edges::check_graph(meta, &table);
    reasons.extend(edges::check_modules(&table, &|rel| {
        let path = root.join(rel);
        if rel == "crates/mf-daemon/src/compiler" && !path.exists() {
            return Ok(vec![]);
        }
        edges::read_rust_files(&path)
    }));
    if reasons.is_empty() {
        compile::check(root, &table, meta, target).map_err(|e| vec![e])
    } else {
        Err(reasons)
    }
}
