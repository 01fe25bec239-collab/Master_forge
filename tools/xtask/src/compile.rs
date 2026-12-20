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
    profile: &str,
) -> Result<BTreeMap<String, PathBuf>, String> {
    let out = cargo(root)
        .env(
            "RUSTC_WORKSPACE_WRAPPER",
            std::env::current_exe().map_err(|e| e.to_string())?,
        )
        .env("MF_CHECK_UNIT", "1")
        .args([
            "build",
            "--profile",
            profile,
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
    std::fs::write(
        target.join(format!("checked-units-{profile}.jsonl")),
        &out.stdout,
    )
    .map_err(|e| e.to_string())?;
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
        if !meta["workspace_members"]
            .as_array()
            .unwrap()
            .contains(&msg["package_id"])
        {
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
        let files = msg["filenames"]
            .as_array()
            .ok_or("missing compiler outputs")?;
        let file = files
            .iter()
            .filter_map(Value::as_str)
            .map(Path::new)
            .find(|p| p.with_extension("d").is_file())
            .ok_or_else(|| format!("{name}: missing dep-info for {files:?}"))?;
        let deps = std::fs::read_to_string(file.with_extension("d")).map_err(|e| e.to_string())?;
        let paths = inputs(root, &deps)?;
        sources(&paths, name, table, meta)?;
        if name == "mf-daemon" && msg["target"]["kind"][0] == "lib" {
            bind_roots(root, &paths, table)?;
        }
        for file in files
            .iter()
            .filter_map(Value::as_str)
            .filter(|s| s.ends_with(".rlib"))
        {
            libs.insert(name.replace('-', "_"), PathBuf::from(file));
        }
    }
    std::fs::write(
        target.join(format!("checked-imports-{profile}.txt")),
        imports.join("\n"),
    )
    .map_err(|e| e.to_string())?;
    Ok(libs)
}

fn probe(
    libs: &BTreeMap<String, PathBuf>,
    allowed: &[&str],
    src: &str,
    expected: Option<&str>,
    config: Option<(&Path, bool, bool)>,
) -> Result<Vec<u8>, String> {
    let mut rustc = Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()));
    rustc.args(["--edition=2024", "--crate-type=lib", "-Funsafe-code", "-"]);
    if let Some((dir, release, test)) = config {
        let path = dir.join(format!("probe-{}.rmeta", std::process::id()));
        rustc.arg(format!("--emit=metadata={},dep-info=-", path.display()));
        if release {
            rustc.arg("-Cdebug-assertions=no");
        }
        if test {
            rustc.arg("--test");
        }
    } else {
        rustc.args(["--emit=metadata", "-o", "-"]);
    }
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
        .stdout(Stdio::piped())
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
        None if out.status.success() => Ok(out.stdout),
        Some(why) if !out.status.success() && diagnostic.contains(why) => Ok(out.stdout),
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
    for profile in ["dev", "release"] {
        let libs = artifacts(root, table, meta, profile)?;
        for row in &table.rows {
            let Some((module, path)) = &row.module else {
                continue;
            };
            let Some(entry) = module_entry(root, path) else {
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
                entry,
                module.rsplit("::").next().unwrap()
            ));
            let dir = Path::new(
                meta["target_directory"]
                    .as_str()
                    .ok_or("missing target directory")?,
            );
            for test in [false, true] {
                let deps = probe(
                    &libs,
                    &allowed.iter().map(String::as_str).collect::<Vec<_>>(),
                    &source,
                    None,
                    Some((dir, profile == "release", test)),
                )
                .map_err(|e| format!("restricted module {module}: {e}"))?;
                let paths = inputs(root, std::str::from_utf8(&deps).map_err(|e| e.to_string())?)?;
                for file in paths {
                    if file != entry
                        && !file.starts_with(root.join(path))
                        && !(row.allowed.contains("mf_verify")
                            && file.starts_with(root.join("crates/mf-daemon/src/verify")))
                    {
                        return Err(format!(
                            "{module} includes forbidden source {}",
                            file.display()
                        ));
                    }
                }
            }
        }
        fixtures(&libs)?;
    }
    Ok(())
}

fn fixtures(libs: &BTreeMap<String, PathBuf>) -> Result<(), String> {
    let probe = |libs: &BTreeMap<String, PathBuf>,
                 allowed: &[&str],
                 src: &str,
                 why: Option<&str>| self::probe(libs, allowed, src, why, None);
    let client = &["mf_types", "mf_wire"];
    probe(libs, client, include_str!("../fixtures/allowed.rs"), None)?;
    probe(
        libs,
        client,
        include_str!("../fixtures/worker.rs"),
        Some("E0463"),
    )?;
    probe(
        libs,
        client,
        include_str!("../fixtures/client.rs"),
        Some("E0423"),
    )?;
    probe(
        libs,
        client,
        include_str!("../fixtures/issuer.rs"),
        Some("E0603"),
    )?;
    probe(
        libs,
        &[],
        include_str!("../fixtures/core.rs"),
        Some("usage of an `unsafe` block"),
    )?;
    probe(
        libs,
        client,
        include_str!("../fixtures/nan_view.rs"),
        Some("E0308"),
    )?;
    Ok(())
}

// Rustc writes several make rules; the first lists all direct inputs.
// Cargo's top-level .d also includes transitive path dependencies.
fn inputs(root: &Path, deps: &str) -> Result<Vec<PathBuf>, String> {
    let (_, files) = deps
        .lines()
        .next()
        .and_then(|l| l.split_once(": "))
        .ok_or("invalid compiler dep-info")?;
    files
        .replace("\\ ", "\x01")
        .split_ascii_whitespace()
        .map(|file| {
            root.join(file.replace('\x01', " "))
                .canonicalize()
                .map_err(|e| format!("{file}: {e}"))
        })
        .collect()
}

fn module_entry(root: &Path, path: &str) -> Option<PathBuf> {
    let base = root.join(path);
    [base.join("mod.rs"), base.with_extension("rs")]
        .into_iter()
        .find(|p| p.is_file())
}

fn bind_roots(root: &Path, paths: &[PathBuf], table: &Table) -> Result<(), String> {
    let lib = root.join("crates/mf-daemon/src/lib.rs");
    let text = std::fs::read_to_string(&lib).map_err(|e| e.to_string())?;
    let compact: String = text
        .lines()
        .map(|l| l.split("//").next().unwrap())
        .flat_map(str::chars)
        .filter(|c| !c.is_whitespace())
        .collect();
    for row in &table.rows {
        let Some((module, path)) = &row.module else {
            continue;
        };
        let name = module.rsplit("::").next().unwrap();
        let decl = format!("mod{name}");
        if name == "compiler" && !compact.contains(&decl) && module_entry(root, path).is_none() {
            continue;
        }
        let entry = module_entry(root, path)
            .ok_or_else(|| format!("{module}: use an isolated module root for compiler checks"))?;
        let relative = entry
            .strip_prefix(lib.parent().unwrap())
            .map_err(|e| e.to_string())?;
        let attr = format!("#[path={:?}]", relative);
        let bound = compact.contains(&format!("{attr}pub{decl};"))
            || compact.contains(&format!("{attr}{decl};"))
            || (name == "compiler" && compact.contains("modcompiler;"));
        if !bound || !paths.contains(&entry) || compact.matches(&decl).count() != 1 {
            return Err(format!(
                "{module}: compiled module root differs from {}",
                entry.display()
            ));
        }
    }
    Ok(())
}

fn sources(paths: &[PathBuf], owner: &str, table: &Table, meta: &Value) -> Result<(), String> {
    let packages = meta["packages"].as_array().unwrap();
    let row = table
        .rows
        .iter()
        .find(|r| r.members.iter().any(|m| m == owner))
        .ok_or("missing owner")?;
    for path in paths {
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
