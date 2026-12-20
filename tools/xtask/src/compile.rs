//! Verify actual build products and compile module roots in isolation. The
//! compiler resolves aliases, re-exports, calls, macros and included code.
use crate::{cargo, edges::Table};
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

// Applies to workspace units only, including tests and generated Rust. There
// are no reviewed unsafe exceptions, even in the OS crate, in this graph.
pub fn wrapper() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    let Some(rustc) = args.next() else {
        return ExitCode::FAILURE;
    };
    if Command::new(rustc)
        .args(args)
        .arg("-Funsafe-code")
        .status()
        .is_ok_and(|s| s.success())
    {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn artifacts(
    root: &Path,
    table: &Table,
    meta: &Value,
) -> Result<BTreeMap<String, PathBuf>, String> {
    let out = cargo(root)
        .env(
            "RUSTC_WORKSPACE_WRAPPER",
            std::env::current_exe().map_err(|e| e.to_string())?,
        )
        .env("MF_CHECK_UNIT", "1")
        .args([
            "build",
            "--locked",
            "--offline",
            "--workspace",
            "--all-targets",
            "--all-features",
            "--message-format=json-render-diagnostics",
        ])
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).into_owned());
    }
    let target = Path::new(
        meta["target_directory"]
            .as_str()
            .ok_or("missing target directory")?,
    );
    std::fs::write(target.join("checked-units.jsonl"), &out.stdout).map_err(|e| e.to_string())?;
    let mut libs = BTreeMap::new();
    let mut imports = Vec::new();
    for line in out.stdout.split(|&b| b == b'\n').filter(|s| !s.is_empty()) {
        let msg: Value = serde_json::from_slice(line).map_err(|e| e.to_string())?;
        if msg["reason"] == "build-finished" {
            continue;
        }
        let pkg = meta["packages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == msg["package_id"])
            .ok_or_else(|| format!("unknown build unit {line:?}"))?;
        let name = pkg["name"].as_str().unwrap();
        if let Some(links) = msg["linked_libs"].as_array() {
            for link in links {
                if !table.permits(
                    "links",
                    &format!("{name}:{}", link.as_str().unwrap_or_default()),
                ) {
                    return Err(format!("{name} requested unapproved native link {link}"));
                }
            }
        }
        if !pkg["source"].is_null() {
            continue;
        }
        if let Some(exe) = msg["executable"].as_str() {
            let out = Command::new("otool")
                .args(["-L", exe])
                .output()
                .map_err(|e| e.to_string())?;
            if !out.status.success() {
                return Err(format!("cannot inspect runtime imports of {name}"));
            }
            for item in String::from_utf8_lossy(&out.stdout).lines().skip(1) {
                let library = item.split_whitespace().next().unwrap_or_default();
                if !table.permits("imports", library) {
                    return Err(format!(
                        "{name} imports unapproved native library {library}"
                    ));
                }
                imports.push(format!("{name} {library}"));
            }
        }
        if let Some(files) = msg["filenames"].as_array() {
            for file in files
                .iter()
                .filter_map(Value::as_str)
                .filter(|s| s.ends_with(".rlib"))
            {
                sources(Path::new(file), name, table, meta)?;
                libs.insert(name.replace('-', "_"), PathBuf::from(file));
            }
        }
    }
    std::fs::write(target.join("checked-imports.txt"), imports.join("\n"))
        .map_err(|e| e.to_string())?;
    Ok(libs)
}

fn probe(
    libs: &BTreeMap<String, PathBuf>,
    allowed: &[&str],
    src: &str,
    expected: Option<&str>,
) -> Result<(), String> {
    let mut rustc = Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()));
    rustc.args([
        "--edition=2024",
        "--crate-type=lib",
        "--emit=metadata",
        "-Funsafe-code",
        "-o",
        "-",
        "-",
    ]);
    for name in allowed {
        let file = libs
            .get(*name)
            .ok_or_else(|| format!("missing compiled library {name}"))?;
        rustc
            .arg("-L")
            .arg(format!(
                "dependency={}",
                file.parent().unwrap().join("deps").display()
            ))
            .arg("--extern")
            .arg(format!("{name}={}", file.display()));
    }
    let mut child = rustc
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    child
        .stdin
        .take()
        .unwrap()
        .write_all(src.as_bytes())
        .map_err(|e| e.to_string())?;
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    let diagnostic = String::from_utf8_lossy(&out.stderr);
    match expected {
        None if out.status.success() => Ok(()),
        Some(why) if !out.status.success() && diagnostic.contains(why) => Ok(()),
        _ => Err(format!(
            "compiler expected {expected:?} for {src}, got {diagnostic}"
        )),
    }
}

pub fn check(root: &Path, table: &Table, meta: &Value, target: &str) -> Result<(), String> {
    if table.build.get("target").and_then(|v| v.as_str()) != Some(target) {
        return Err(format!("no reviewed build graph for {target}"));
    }
    let files = table
        .build
        .get("generated")
        .and_then(|v| v.as_table())
        .ok_or("missing generated code inventory")?;
    for (file, hash) in files {
        let out = Command::new("shasum")
            .args(["-a", "256"])
            .arg(root.join(file))
            .output()
            .map_err(|e| e.to_string())?;
        if !out.status.success()
            || String::from_utf8_lossy(&out.stdout)
                .split_whitespace()
                .next()
                != hash.as_str()
        {
            return Err(format!(
                "unreviewed generated input {file}, check the schema and regenerate"
            ));
        }
    }
    let libs = artifacts(root, table, meta)?;
    for row in &table.rows {
        let Some((module, path)) = &row.module else {
            continue;
        };
        let mut source = String::new();
        let mut allowed = Vec::new();
        for dep in &row.allowed {
            if dep == "mf_verify" {
                source.push_str(&format!(
                    "#[path={:?}] pub mod mf_verify;\n",
                    root.join("crates/mf-daemon/src/verify/mod.rs")
                ));
            } else {
                allowed.push(dep.replace('-', "_"));
            }
        }
        source.push_str(&format!(
            "#[path={:?}] pub mod {};",
            root.join(path).join("mod.rs"),
            module.rsplit("::").next().unwrap()
        ));
        probe(
            &libs,
            &allowed.iter().map(String::as_str).collect::<Vec<_>>(),
            &source,
            None,
        )
        .map_err(|e| format!("restricted module {module}: {e}"))?;
    }
    let client = &["mf_types", "mf_wire"];
    probe(&libs, client, include_str!("../fixtures/allowed.rs"), None)?;
    probe(
        &libs,
        client,
        include_str!("../fixtures/worker.rs"),
        Some("E0463"),
    )?;
    probe(
        &libs,
        client,
        include_str!("../fixtures/client.rs"),
        Some("E0423"),
    )?;
    probe(
        &libs,
        client,
        include_str!("../fixtures/issuer.rs"),
        Some("E0603"),
    )?;
    probe(
        &libs,
        &[],
        include_str!("../fixtures/core.rs"),
        Some("usage of an `unsafe` block"),
    )?;
    Ok(())
}

// Cargo's per-library dep-info includes source inputs from transitive path
// dependencies, even for include! and #[path] outside a module's directory.
fn sources(lib: &Path, owner: &str, table: &Table, meta: &Value) -> Result<(), String> {
    let packages = meta["packages"].as_array().unwrap();
    let row = table
        .rows
        .iter()
        .find(|r| r.members.iter().any(|m| m == owner))
        .ok_or("missing owner")?;
    let deps = std::fs::read_to_string(lib.with_extension("d")).map_err(|e| e.to_string())?;
    let (_, inputs) = deps.split_once(": ").ok_or("invalid compiler dep-info")?;
    for input in inputs.replace("\\ ", "\x01").split_ascii_whitespace() {
        let path = PathBuf::from(input.replace('\x01', " "))
            .canonicalize()
            .map_err(|e| e.to_string())?;
        let source = packages
            .iter()
            .filter(|p| p["source"].is_null())
            .filter_map(|p| {
                let dir = Path::new(p["manifest_path"].as_str()?).parent()?;
                path.starts_with(dir).then_some((dir, p["name"].as_str()?))
            })
            .max_by_key(|(dir, _)| dir.components().count());
        let Some((_, dependency)) = source else {
            return Err(format!(
                "{owner} includes an unreviewed source {}",
                path.display()
            ));
        };
        if owner != dependency
            && !row.allowed.contains(dependency)
            && !(dependency == "forge-decision" && row.allowed.contains("mf-check"))
        {
            return Err(format!(
                "{owner} includes code from forbidden {dependency}: {}",
                path.display()
            ));
        }
    }
    Ok(())
}
