#![forbid(unsafe_code)]
//! Build checks of this repository.
//!
//! `cargo xtask ci`     everything below except `wire`, offline
//! `cargo xtask rules`  format, licences and the edge table (one system is enough)
//! `cargo xtask test`   compiled parts, lints, build and tests (run on every system)
//! `cargo xtask python` the tests of the Python SDK with its two helper programs
//! `cargo xtask edges`  the edge table and the compiled parts only
//! `cargo xtask licences`  source and third-party use checks only
//! `cargo xtask wire`   check regeneration separately using protoc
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
    let result = match names.as_slice() {
        ["ci"] => ci(&root),
        ["rules"] => rules(&root),
        ["test"] => test(&root),
        ["python"] => python(&root),
        ["edges"] => graph_step(&root).and_then(|()| compiled_step(&root)),
        ["licences"] => licences_step(&root),
        ["wire"] | ["wire", "--write"] => {
            wire::run(&root, names.len() == 2).map_err(|e| vec![e.to_string()])
        }
        _ => Err(vec![
            "usage: cargo xtask ci | rules | test | python | edges | licences | wire [--write]"
                .to_string(),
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
    rules(root)?;
    test(root)?;
    python(root)
}

/// Runs every test below `sdk/python/tests`. Fails on an old Python and also
/// if no test was found, which older versions would count as a pass.
const PYTHON_TESTS: &str = "\
import sys, unittest
if sys.version_info < (3, 9): sys.exit('Python 3.9 or newer is needed')
tests = unittest.defaultTestLoader.discover('tests', top_level_dir='.')
result = unittest.TextTestRunner().run(tests)
sys.exit(not (result.wasSuccessful() and result.testsRun))
";

fn python(root: &Path) -> Result<(), Vec<String>> {
    run(
        root,
        "helpers of the Python tests",
        &[
            "build",
            "--offline",
            "--locked",
            "-p",
            "mf-client",
            "-p",
            "proposal-harness",
        ],
    )?;
    let built = |name: &str| {
        root.join("target/xtask-checks/debug")
            .join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
    };
    let mut last = String::new();
    for program in ["python3", "python"] {
        println!("xtask: python: {program} runs the tests in sdk/python");
        match Command::new(program)
            .current_dir(root.join("sdk/python"))
            .env("MF_SDK_HELPER", built("mf-sdk-helper"))
            .env("MF_PROPOSAL_HARNESS", built("proposal-harness"))
            .args(["-B", "-c", PYTHON_TESTS])
            .status()
        {
            Ok(s) if s.success() => return Ok(()),
            Ok(s) => last = format!("the Python tests failed ({s}); see the output above"),
            // Only a missing program moves on to the next name.
            Err(e) => {
                last = format!("could not start {program}: {e}");
                continue;
            }
        }
        break;
    }
    Err(vec![last])
}

fn rules(root: &Path) -> Result<(), Vec<String>> {
    run(root, "format", &["fmt", "--all", "--", "--check"])?;
    licences_step(root)?;
    graph_step(root)
}

fn licences_step(root: &Path) -> Result<(), Vec<String>> {
    println!("xtask: licences: verify source, notices and use");
    licences::check(root, &metadata(root, &host_target()?)?)
}

fn test(root: &Path) -> Result<(), Vec<String>> {
    compiled_step(root)?;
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
            "-F",
            "clippy::undocumented_unsafe_blocks",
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

/// The resolved graph of the locked workspace as one system sees it.
fn metadata(root: &Path, target: &str) -> Result<serde_json::Value, Vec<String>> {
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
            target,
        ])
        .output()
        .map_err(|e| vec![format!("edges could not start cargo metadata: {e}")])?;
    if !out.status.success() {
        return Err(vec![format!(
            "cargo metadata failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )]);
    }
    serde_json::from_slice(&out.stdout)
        .map_err(|e| vec![format!("cargo metadata gave unreadable output: {e}")])
}

fn edge_table(root: &Path) -> Result<edges::Table, Vec<String>> {
    let path = root.join("tools/xtask/edges.toml");
    let text = std::fs::read_to_string(&path)
        .map_err(|e| vec![format!("cannot read {}: {e}", path.display())])?;
    edges::Table::parse(&text).map_err(|e| vec![e])
}

fn reviewed_target(table: &edges::Table) -> Result<&str, Vec<String>> {
    table
        .build
        .get("target")
        .and_then(|v| v.as_str())
        .ok_or_else(|| vec!["edges.toml names no reviewed build target".to_string()])
}

/// The reviewed graph describes one system. Cargo can resolve it on any other.
fn graph_step(root: &Path) -> Result<(), Vec<String>> {
    let table = edge_table(root)?;
    let reasons = edges::check_graph(&metadata(root, reviewed_target(&table)?)?, &table);
    if reasons.is_empty() {
        Ok(())
    } else {
        Err(reasons)
    }
}

/// Linked files, runtime imports and compiler probes need the reviewed system.
/// Elsewhere this says so and checks nothing. It is not a pass.
fn compiled_step(root: &Path) -> Result<(), Vec<String>> {
    let table = edge_table(root)?;
    let target = host_target()?;
    let reviewed = reviewed_target(&table)?;
    if reviewed != target {
        println!(
            "xtask: compiled parts: not checked on this system ({target}), only on {reviewed}"
        );
        return Ok(());
    }
    println!("xtask: compiled parts: build all targets and run compiler probes");
    compile::check(root, &table, &metadata(root, &target)?, &target).map_err(|e| vec![e])
}
