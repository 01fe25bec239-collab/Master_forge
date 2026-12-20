//! Verify actual build products and compile module roots in isolation. The
//! compiler resolves aliases, re-exports, calls, macros and included code.
use crate::{cargo, edges::Table};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

// Applies to workspace units only, including tests and generated Rust. The one
// reviewed exception is the library of the OS crate with its unit tests. Its
// blocks stand alone even inside an unsafe function, and the lint step asks
// for a reason at each one.
pub fn wrapper() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    let Some(rustc) = args.next() else {
        return ExitCode::FAILURE;
    };
    let args: Vec<_> = args.collect();
    let package = std::env::var("CARGO_PKG_NAME").unwrap_or_default();
    let unit = args
        .iter()
        .position(|a| a == "--crate-name")
        .and_then(|i| args.get(i + 1)?.to_str())
        .unwrap_or_default();
    let refused = if (package.as_str(), unit) == ("mf-os", "mf_os") {
        "-Funsafe-op-in-unsafe-fn"
    } else {
        "-Funsafe-code"
    };
    if Command::new(rustc)
        .args(&args)
        .arg(refused)
        .status()
        .is_ok_and(|s| s.success())
    {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

#[derive(Default)]
struct Artifacts {
    libs: BTreeMap<String, PathBuf>,
    daemon_inputs: BTreeSet<PathBuf>,
}

// The nested --workspace build publishes its own debug/xtask. Launch rustc
// via an independent copy outside Cargo's outputs, published atomically.
fn compiler_wrapper(exe: &Path, target: &Path) -> Result<PathBuf, String> {
    let dir = target.join("checked-wrapper");
    let wrapper = dir.join("xtask");
    let temp = dir.join(format!("xtask-{}", std::process::id()));
    std::fs::create_dir_all(&dir)
        .and_then(|()| std::fs::copy(exe, &temp))
        .and_then(|_| std::fs::rename(&temp, &wrapper))
        .map_err(|e| format!("cannot publish compiler wrapper: {e}"))?;
    Ok(wrapper)
}

#[test]
fn wrapper_survives_workspace_relink() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target")
        .join(format!("relink-{}", std::process::id()));
    let exe = dir.join("debug/xtask");
    std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
    std::fs::write(&exe, b"running").unwrap();
    let wrapper = compiler_wrapper(&exe, &dir).unwrap();
    // Cargo removes the top-level artifact while linking the workspace binary.
    std::fs::remove_file(&exe).unwrap();
    let during = std::fs::read(&wrapper);
    std::fs::write(&exe, b"rebuilt").unwrap();
    let after = std::fs::read(&wrapper);
    std::fs::remove_dir_all(dir).unwrap();
    assert_eq!(during.unwrap(), b"running");
    assert_eq!(after.unwrap(), b"running");
}

fn artifacts(root: &Path, table: &Table, meta: &Value, profile: &str) -> Result<Artifacts, String> {
    let out = cargo(root)
        .env(
            "RUSTC_WORKSPACE_WRAPPER",
            compiler_wrapper(
                &std::env::current_exe().map_err(|e| e.to_string())?,
                Path::new(
                    meta["target_directory"]
                        .as_str()
                        .ok_or("missing target directory")?,
                ),
            )?,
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
    let mut built = Artifacts::default();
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
        let test = msg["target"]["kind"].as_array().is_some_and(|k| {
            k.iter()
                .any(|k| k == "test" || k == "example" || k == "bench")
        });
        sources(root, &paths, name, test, table, meta)?;
        if name == "mf-daemon" {
            built
                .daemon_inputs
                .extend(bind_roots(root, &msg["target"], &paths, table)?);
        }
        for file in files
            .iter()
            .filter_map(Value::as_str)
            .filter(|s| s.ends_with(".rlib"))
        {
            built
                .libs
                .insert(name.replace('-', "_"), PathBuf::from(file));
        }
    }
    std::fs::write(
        target.join(format!("checked-imports-{profile}.txt")),
        imports.join("\n"),
    )
    .map_err(|e| e.to_string())?;
    Ok(built)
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
    InputRoles::discover(root, meta, table)?;
    for profile in ["dev", "release"] {
        let Artifacts {
            libs,
            daemon_inputs,
        } = artifacts(root, table, meta, profile)?;
        // Apply the row check to actual source, including non-.rs fragments.
        // Data embedded with include_bytes! or include_str! is never Rust.
        let reasons = crate::edges::check_modules(table, &|rel| {
            let base = root.join(rel);
            daemon_inputs
                .iter()
                .filter(|file| file.starts_with(&base))
                .map(|file| {
                    let text = std::fs::read_to_string(file).map_err(|e| e.to_string())?;
                    Ok((file.display().to_string(), text))
                })
                .collect()
        });
        if !reasons.is_empty() {
            return Err(reasons.join("\n"));
        }
        for row in &table.rows {
            let Some((module, path)) = &row.module else {
                continue;
            };
            let Some(entry) = module_entry(root, path).filter(|p| daemon_inputs.contains(p)) else {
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
            let mut isolated = BTreeSet::new();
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
                        && file != root.join("Cargo.lock")
                        && !file.starts_with(root.join(path))
                        && !(row.allowed.contains("mf_verify")
                            && file.starts_with(root.join("crates/mf-daemon/src/verify")))
                    {
                        return Err(format!(
                            "{module} includes forbidden source {}",
                            file.display()
                        ));
                    }
                    isolated.insert(file);
                }
            }
            // A daemon target can also include a file under the restricted
            // directory via an unrelated module. The isolated build must have
            // checked that file under the row's own dependency allowlist.
            let base = root.join(path);
            for file in daemon_inputs.difference(&isolated) {
                if file == &entry || file.starts_with(&base) {
                    return Err(format!(
                        "{module}: input outside the isolated build: {}",
                        file.display()
                    ));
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

// Cargo's dep-info also includes transitive inputs and data assets. Start at
// this target's actual source and follow only Rust module and include! edges.
fn bind_roots(
    root: &Path,
    target: &Value,
    paths: &[PathBuf],
    table: &Table,
) -> Result<BTreeSet<PathBuf>, String> {
    let daemon = root.join("crates/mf-daemon");
    let lib = daemon.join("src/lib.rs");
    let src = Path::new(
        target["src_path"]
            .as_str()
            .ok_or("missing daemon target path")?,
    )
    .canonicalize()
    .map_err(|e| e.to_string())?;
    let library = target["kind"][0] == "lib";
    if !src.starts_with(&daemon) || !paths.contains(&src) || library != (src == lib) {
        return Err(format!("unexpected daemon target root {}", src.display()));
    }
    let mut restricted = BTreeMap::new();
    for (module, path) in table.rows.iter().filter_map(|row| row.module.as_ref()) {
        let name = module.rsplit("::").next().unwrap();
        restricted.insert(name, module_entry(root, path));
    }
    let mut bound = BTreeSet::new();
    let mut seen = BTreeSet::new();
    let mut pending = vec![(src.clone(), src.parent().unwrap().to_owned())];
    while let Some((file, dir)) = pending.pop() {
        if !seen.insert(file.clone()) {
            continue;
        }
        for (name, entry) in &restricted {
            if (file.file_stem() == Some((*name).as_ref())
                || file.ends_with(format!("{name}/mod.rs")))
                && Some(&file) != entry.as_ref()
            {
                return Err(format!("unbound {name} source {}", file.display()));
            }
        }
        let text =
            std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
        let tokens = module_tokens(&text)?;
        let mut dirs = vec![dir];
        let mut attribute = None;
        let mut depth = 0;
        for (i, &token) in tokens.iter().enumerate() {
            let rest = &tokens[i..];
            let fail = |why: &str| {
                let owner = restricted
                    .iter()
                    .find(|(_, entry)| entry.as_ref() == Some(&file))
                    .map_or("mf-daemon", |(name, _)| name);
                format!(
                    "{owner} in {}: {why}: {}",
                    file.display(),
                    rest[..rest.len().min(8)].join(" ")
                )
            };
            let dir = dirs.last().unwrap();
            let name = ident(token);
            if matches!(rest, [_, "!", "(" | "[" | "{", ..])
                && name.starts_with(|c: char| c.is_alphabetic() || c == '_')
                && !matches!(
                    token,
                    "if" | "while"
                        | "return"
                        | "break"
                        | "yield"
                        | "match"
                        | "in"
                        | "as"
                        | "let"
                        | "else"
                )
                && (!toolchain_path(&tokens[..i]) || !listed(TOOLCHAIN_MACROS, name))
            {
                return Err(fail(
                    "expected a listed macro by bare name or std/core path",
                ));
            }
            let item = match rest {
                ["extern", "crate", _, "as", alias, ..] => Some(*alias),
                ["static", "mut", item, ..] => Some(*item),
                [
                    "fn" | "mod" | "const" | "static" | "struct" | "enum" | "type" | "trait"
                    | "union",
                    item,
                    ..,
                ] => Some(*item),
                _ => None,
            };
            if item.is_some_and(|item| matches!(ident(item), "std" | "core")) {
                return Err(fail("item shadows a toolchain macro path"));
            }
            match token {
                "[" | "(" | "{" => {
                    if token == "["
                        && (tokens[..i].ends_with(&["#"]) || tokens[..i].ends_with(&["#", "!"]))
                    {
                        attribute = Some((depth, i + 1));
                    }
                    if token == "{" {
                        let mut next = dir.clone();
                        if i >= 2 && tokens[i - 2] == "mod" {
                            next.push(ident(tokens[i - 1]));
                        }
                        dirs.push(next);
                    }
                    depth += 1;
                }
                "]" | ")" | "}" => {
                    depth -= 1;
                    if let Some((at, first)) = attribute
                        && at == depth
                    {
                        check_attribute(&tokens[first..i], true).map_err(fail)?;
                        attribute = None;
                    }
                    if token == "}" {
                        dirs.pop();
                    }
                }
                _ if name == "macro_rules" && rest.get(1) == Some(&"!") => {
                    return Err(fail("macro_rules! is forbidden in daemon targets"));
                }
                "macro_use" if attribute.is_some() => {
                    return Err(fail("#[macro_use] is forbidden in daemon targets"));
                }
                "use" if rest.get(1) != Some(&"<") => {
                    check_use(&rest[1..], true).map_err(|e| fail(&e))?;
                }
                _ if name == "path" && attribute.is_some() && rest.get(1) == Some(&"=") => {
                    if file != lib
                        || depth != 1
                        || i < 2
                        || approved_binding(&tokens[i - 2..]).is_none()
                    {
                        return Err(fail("unapproved #[path]"));
                    }
                }
                _ if matches!(name, "include" | "include_str" | "include_bytes")
                    && rest.get(1) == Some(&"!") =>
                {
                    let literal = plain_path(rest).ok_or_else(|| {
                        fail("expected a plain string literal path without escapes or raw strings")
                    })?;
                    if name == "include"
                        && let Ok(child) = file.parent().unwrap().join(literal).canonicalize()
                        && paths.contains(&child)
                    {
                        if restricted.values().flatten().any(|entry| entry == &child)
                            || child == lib
                        {
                            return Err(fail("include! cannot rebind a restricted module root"));
                        }
                        pending.push((child.clone(), child.parent().unwrap().to_owned()));
                    }
                }
                "mod" => {
                    let Some(&name) = rest.get(1) else {
                        return Err(fail("unresolved module"));
                    };
                    let name = ident(name);
                    if let Some(entry) = restricted.get(name) {
                        if file != lib
                            || !library
                            || depth != 0
                            || rest.get(2) != Some(&";")
                            || !bound.insert(name.to_owned())
                        {
                            return Err(fail("unbound restricted module"));
                        }
                        let entry = entry
                            .as_ref()
                            .ok_or_else(|| fail("expected an isolated module root"))?;
                        let expected = match name {
                            "mf_verify" | "mf_research" => {
                                let relative = i
                                    .checked_sub(7)
                                    .and_then(|start| approved_binding(&tokens[start..]))
                                    .ok_or_else(|| fail("missing approved path binding"))?;
                                lib.parent().unwrap().join(relative)
                            }
                            "compiler" => module_entry(root, "crates/mf-daemon/src/compiler")
                                .ok_or_else(|| fail("missing compiler root"))?,
                            _ => return Err(fail("unknown restricted module")),
                        };
                        if entry != &expected || !paths.contains(entry) {
                            return Err(fail("compiled module path differs from edge table"));
                        }
                        let dir = if entry.ends_with("mod.rs") {
                            entry.parent().unwrap().to_owned()
                        } else {
                            entry.with_extension("")
                        };
                        pending.push((entry.clone(), dir));
                    } else if rest.get(2) == Some(&";") {
                        let base = dir.join(name);
                        for child in [base.with_extension("rs"), base.join("mod.rs")] {
                            if paths.contains(&child) {
                                pending.push((child, base.clone()));
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
    if library {
        for name in restricted.keys().copied() {
            if name != "compiler" && !bound.contains(name) {
                return Err(format!(
                    "mf-daemon::{name}: expected an isolated module root in {}",
                    lib.display()
                ));
            }
        }
    }
    Ok(seen)
}

fn approved_binding(tokens: &[&str]) -> Option<&'static str> {
    let [
        "#",
        "[",
        "path",
        "=",
        literal,
        "]",
        "pub",
        "mod",
        name,
        ";",
        ..,
    ] = tokens
    else {
        return None;
    };
    match (*literal, *name) {
        ("\"research/mod.rs\"", "mf_research") => Some("research/mod.rs"),
        ("\"verify/mod.rs\"", "mf_verify") => Some("verify/mod.rs"),
        _ => None,
    }
}

// Public macro names from std and core in the pinned Rust toolchain, including
// submodules. Refresh this set on toolchain changes. Matching is by leaf:
// std::vec::Vec is a type, std::vec is also a macro.
const TOOLCHAIN_MACROS: &str = "
addr_of addr_of_mut asm assert assert_eq assert_matches assert_ne assert_unsafe_precondition
cfg cfg_select class column compile_error concat concat_bytes const_error const_format_args
dbg debug_assert debug_assert_eq debug_assert_matches debug_assert_ne deref env eprint eprintln
field_of file format format_args global_asm hash_map include include_bytes include_str
is_aarch64_feature_detected is_arm_feature_detected is_loongarch_feature_detected
is_mips64_feature_detected is_mips_feature_detected is_powerpc64_feature_detected
is_powerpc_feature_detected is_riscv_feature_detected is_s390x_feature_detected
is_x86_feature_detected iter join line log_syntax matches mir module_path naked_asm
offset_of option_env panic pattern_type pin place print println ready return_address
selector simd_swizzle stringify thread_local todo trace_macros try type_ascribe
unimplemented unreachable unwrap_binder vec wrap_binder write writeln";

const DERIVES: &str = "Debug Clone Copy PartialEq Eq PartialOrd Ord Hash Default";
const ATTRIBUTES: &str = "
allow automatically_derived cfg cfg_attr cold collapse_debuginfo crate_name crate_type default
deny deprecated derive doc expect export_name forbid global_allocator ignore inline
instruction_set link link_name link_ordinal link_section must_use no_implicit_prelude no_link
no_main no_mangle no_std non_exhaustive panic_handler path recursion_limit repr should_panic
target_feature test track_caller type_length_limit unsafe used warn windows_subsystem";

fn ident(token: &str) -> &str {
    token.strip_prefix("r#").unwrap_or(token)
}

// A leading :: is fine, but a longer path ending in ::std or ::core
// can point at an unrelated module.
fn toolchain_path(prefix: &[&str]) -> bool {
    let [head @ .., ":", ":"] = prefix else {
        return true;
    };
    let Some((owner, head)) = head.split_last() else {
        return false;
    };
    if !matches!(ident(owner), "std" | "core") {
        return false;
    }
    match head {
        [.., parent, ":", ":"] => {
            !parent.starts_with(|c: char| c == '_' || c.is_alphabetic())
                || matches!(
                    *parent,
                    "return" | "if" | "match" | "while" | "break" | "in"
                )
        }
        _ => true,
    }
}

fn listed(list: &str, name: &str) -> bool {
    list.split_whitespace().any(|item| item == name)
}

// Split only at top-level commas. A cfg_attr condition can contain nested
// predicates and each following attribute is subject to the same rules.
fn check_attribute(tokens: &[&str], daemon: bool) -> Result<(), &'static str> {
    let Some((name, args)) = tokens.split_first() else {
        return Err("missing attribute");
    };
    let name = ident(name);
    if !daemon {
        match name {
            "path" => return Err("unapproved #[path] or cfg_attr path"),
            "cfg_attr" => {}
            _ => return Ok(()),
        }
    }
    if !listed(ATTRIBUTES, name) || args.first() == Some(&":") {
        return Err("unsupported macro or attribute");
    }
    if !matches!(name, "derive" | "cfg_attr" | "unsafe") {
        return Ok(());
    }
    let ["(", args @ .., ")"] = args else {
        return Err("expected attribute arguments");
    };
    let mut depth = 0;
    let parts = args.split(|token| match *token {
        "(" | "[" | "{" => {
            depth += 1;
            false
        }
        ")" | "]" | "}" => {
            depth -= 1;
            false
        }
        _ => *token == "," && depth == 0,
    });
    for part in parts
        .skip(usize::from(name == "cfg_attr"))
        .filter(|p| !p.is_empty())
    {
        if name == "derive" {
            if !matches!(part, [item] if listed(DERIVES, ident(item))) {
                return Err("expected a bare built-in derive");
            }
        } else {
            check_attribute(part, daemon)?;
        }
    }
    Ok(())
}

// Cargo dep-info omits inactive edges and does not identify data. Discover
// both roles before building any targets or applying daemon-specific checks.
// Only named Rust inputs enter the queue, regardless of their extension.
#[derive(Default)]
struct InputRoles {
    rust: BTreeSet<PathBuf>,
    data: BTreeSet<PathBuf>,
    pending: BTreeSet<(PathBuf, PathBuf)>,
    errors: BTreeSet<String>,
}

impl InputRoles {
    fn source(&mut self, file: PathBuf, dir: PathBuf) {
        if let Ok(file) = file.canonicalize() {
            self.rust.insert(file.clone());
            self.pending
                .insert((file, dir.canonicalize().unwrap_or(dir)));
        }
    }

    fn collect(root: &Path, meta: &Value, blocked: &BTreeSet<PathBuf>) -> Result<Self, String> {
        let mut roles = Self::default();
        let members = meta["workspace_members"]
            .as_array()
            .ok_or("missing members")?;
        for package in meta["packages"].as_array().ok_or("missing packages")? {
            if !members.contains(&package["id"]) {
                continue;
            }
            for target in package["targets"].as_array().ok_or("missing targets")? {
                let file = Path::new(target["src_path"].as_str().ok_or("missing source")?);
                roles.source(
                    file.to_owned(),
                    file.parent().ok_or("missing directory")?.to_owned(),
                );
            }
        }
        let lock = root.join("Cargo.lock");
        let mut seen = BTreeSet::new();
        while let Some((file, dir)) = roles.pending.pop_first() {
            if file == lock
                || blocked.contains(&file)
                || roles.data.contains(&file)
                || !seen.insert((file.clone(), dir.clone()))
            {
                continue;
            }
            if !file.starts_with(root) {
                roles
                    .errors
                    .insert(format!("unreviewed source {}", file.display()));
                continue;
            }
            if let Err(error) =
                roles.scan(&file, dir, file == root.join("crates/mf-daemon/src/lib.rs"))
            {
                roles.errors.insert(format!("{}: {error}", file.display()));
            }
        }
        Ok(roles)
    }

    fn discover(root: &Path, meta: &Value, table: &Table) -> Result<(), String> {
        let roles = Self::collect(root, meta, &BTreeSet::new())?;
        let lock = root.join("Cargo.lock");
        if let Some(first) = roles.rust.intersection(&roles.data).next() {
            // An earlier source may have been scanned before a sibling named
            // it as data. Ignore edges through such files when choosing the
            // diagnostic. Cycles with no independent conflict use stable order.
            let blocked = roles.rust.intersection(&roles.data).cloned().collect();
            let direct = Self::collect(root, meta, &blocked)?;
            let path = direct
                .rust
                .intersection(&direct.data)
                .next()
                .unwrap_or(first);
            return Err(format!(
                "file used as both Rust and data: {}",
                path.display()
            ));
        }
        if let Some(file) = roles.rust.iter().find(|file| {
            file.strip_prefix(root)
                .is_ok_and(|f| table.data.keys().any(|folder| f.starts_with(folder)))
        }) {
            return Err(format!("Rust source in a data folder: {}", file.display()));
        }
        if roles.rust.contains(&lock) {
            return Err("Cargo.lock is data only, never a Rust source".into());
        }
        if let Some(error) = roles.errors.into_iter().next() {
            return Err(error);
        }
        only_parts(&roles.rust, meta, table)
    }

    fn scan(&mut self, file: &Path, dir: PathBuf, daemon_lib: bool) -> Result<(), String> {
        let text = std::fs::read_to_string(file).map_err(|e| e.to_string())?;
        let tokens = module_tokens(&text)?;
        let parent = file.parent().unwrap();
        let mut dirs = vec![dir];
        // Reject redirects and aliases before interpreting any edge from
        // this source. An import can affect a call that precedes it.
        check_input_syntax(&tokens, daemon_lib)?;
        for (i, &token) in tokens.iter().enumerate() {
            let rest = &tokens[i..];
            let dir = dirs.last().unwrap();
            match token {
                "{" => {
                    let mut next = dir.clone();
                    if let [.., "mod", name] = &tokens[..i] {
                        next.push(ident(name));
                    }
                    dirs.push(next);
                }
                "}" if dirs.len() > 1 => {
                    dirs.pop();
                }
                "mod" if rest.get(2) == Some(&";") => {
                    if let Some(path) = i
                        .checked_sub(7)
                        .and_then(|start| approved_binding(&tokens[start..]))
                    {
                        let child = parent.join(path);
                        self.source(child.clone(), child.parent().unwrap().to_owned());
                    } else {
                        let base = dir.join(ident(rest[1]));
                        self.source(base.with_extension("rs"), base.clone());
                        self.source(base.join("mod.rs"), base);
                    }
                }
                _ if matches!(ident(token), "include" | "include_str" | "include_bytes")
                    && rest.get(1) == Some(&"!") =>
                {
                    if let Some(path) = include_literal(rest).and_then(literal_path) {
                        if let Ok(child) = parent.join(path).canonicalize() {
                            if ident(token) == "include" {
                                if let Some(parent) = child.parent() {
                                    self.source(child.clone(), parent.to_owned());
                                }
                            } else {
                                self.data.insert(child);
                            }
                        }
                    } else {
                        self.errors.insert(format!(
                            "{}: use a plain string literal path for {token}!",
                            file.display()
                        ));
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
}

// Expansion can forward attributes onto a module or rename an include
// macro. Refuse these tokens even in matchers and inactive macro arms.
fn check_macro_body(tokens: &[&str]) -> Result<(), String> {
    let mut depth = 0usize;
    for (i, &token) in tokens.iter().enumerate() {
        match ident(token) {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Ok(());
                }
            }
            "mod" | "use" | "include" | "include_str" | "include_bytes" => {
                return Err(format!(
                    "macro_rules! body contains forbidden token {token}"
                ));
            }
            "extern" if tokens.get(i + 1).is_some_and(|t| ident(t) == "crate") => {
                return Err("macro_rules! body contains forbidden extern crate".into());
            }
            _ => {}
        }
    }
    Err("unterminated macro_rules! body".into())
}

// These restrictions apply to every workspace owner. Only the two
// reviewed top-level daemon bindings may override the module directory.
fn check_input_syntax(tokens: &[&str], daemon_lib: bool) -> Result<(), String> {
    let mut depth = 0usize;
    let mut attribute = None;
    for (i, &token) in tokens.iter().enumerate() {
        let rest = &tokens[i..];
        match token {
            "[" | "(" | "{" => {
                if token == "["
                    && (tokens[..i].ends_with(&["#"]) || tokens[..i].ends_with(&["#", "!"]))
                {
                    attribute = Some((depth, i));
                }
                depth += 1;
            }
            "]" | ")" | "}" => {
                depth = depth.saturating_sub(1);
                if let Some((level, bracket)) = attribute
                    && depth == level
                {
                    attribute = None;
                    let binding = daemon_lib
                        && level == 0
                        && approved_binding(&tokens[bracket - 1..]).is_some();
                    if !binding {
                        check_attribute(&tokens[bracket + 1..i], false).map_err(|error| {
                            format!(
                                "{error}: {}",
                                tokens[bracket..(i + 5).min(tokens.len())].join(" ")
                            )
                        })?;
                    }
                }
            }
            _ if ident(token) == "macro_rules" && rest.get(1) == Some(&"!") => {
                check_macro_body(rest.get(3..).ok_or("missing macro_rules! body")?)?;
            }
            "use" if rest.get(1) != Some(&"<") => check_use(&rest[1..], false)?,
            _ if matches!(ident(token), "include" | "include_str" | "include_bytes")
                && rest.get(1) == Some(&"!")
                && !toolchain_path(&tokens[..i]) =>
            {
                return Err(format!(
                    "include macro {token}! requires its own name or a std/core path"
                ));
            }
            _ => {}
        }
    }
    Ok(())
}

// A row can open one module of a package. The name of that package must then
// always be followed by this module, in every file and every inactive edge.
fn only_parts(rust: &BTreeSet<PathBuf>, meta: &Value, table: &Table) -> Result<(), String> {
    for package in meta["packages"].as_array().ok_or("missing packages")? {
        let name = package["name"].as_str().unwrap_or_default();
        let Some((from, part)) = table
            .rows
            .iter()
            .find(|r| package["source"].is_null() && r.members.iter().any(|m| m == name))
            .and_then(|r| r.only.as_ref())
        else {
            continue;
        };
        let from = from.replace('-', "_");
        let dir = Path::new(package["manifest_path"].as_str().ok_or("missing path")?)
            .parent()
            .and_then(|d| d.canonicalize().ok())
            .ok_or("missing directory")?;
        for file in rust.iter().filter(|f| f.starts_with(&dir)) {
            let text = std::fs::read_to_string(file).map_err(|e| e.to_string())?;
            let tokens = module_tokens(&text)?;
            for (i, token) in tokens.iter().enumerate() {
                let fits = matches!(&tokens[i + 1..], [":", ":", next, ..] if ident(next) == part);
                if ident(token) == from && !fits {
                    return Err(format!(
                        "{}: {name} may name only {from}::{part}",
                        file.display()
                    ));
                }
            }
        }
    }
    Ok(())
}

fn literal_path(token: &str) -> Option<&str> {
    if let Some(raw) = token.strip_prefix('r') {
        let (hashes, rest) = raw.split_once('"')?;
        return rest.strip_suffix(hashes)?.strip_suffix('"');
    }
    token
        .strip_prefix('"')?
        .strip_suffix('"')
        .filter(|s| !s.contains('\\'))
}

fn check_binding(path: &[&str], alias: Option<&str>, daemon: bool) -> Result<(), String> {
    let path = match path {
        [prefix @ .., "self"] if !prefix.is_empty() => prefix,
        _ => path,
    };
    let leaf = *path.last().ok_or("empty macro import")?;
    let bound = alias.unwrap_or(leaf);
    if daemon && matches!(bound, "std" | "core") {
        return Err(format!("import shadows a toolchain macro path: {bound}"));
    }
    if listed("include include_str include_bytes", leaf)
        || listed("include include_str include_bytes", bound)
    {
        return Err(format!(
            "include macro import {} is not allowed",
            path.join("::")
        ));
    }
    if daemon
        && !matches!(path, ["std" | "core", ..] | ["", "std" | "core", ..])
        && [TOOLCHAIN_MACROS, DERIVES, ATTRIBUTES]
            .iter()
            .any(|list| listed(list, bound))
    {
        return Err(format!(
            "reserved macro or attribute name {bound}: import under another name, e.g. use {} as {bound}_paths",
            path.join("::")
        ));
    }
    Ok(())
}

// Keep the prefix at each brace so aliases and nested use groups are checked
// against the imported item, even when it is renamed to an unrelated name.
fn check_use(tokens: &[&str], daemon: bool) -> Result<(), String> {
    if tokens.starts_with(&["super", ":", ":", "*", ";"]) {
        return Ok(());
    }
    let mut path = Vec::new();
    let mut groups = Vec::new();
    let mut items = tokens.iter().copied();
    let mut closed_group = false;
    let mut alias = None;
    while let Some(token) = items.next() {
        match token {
            "*" if daemon => {
                return Err("macro glob import refused: only use super::* is allowed".into());
            }
            "*" if matches!(
                path.as_slice(),
                ["std" | "core", ..] | ["", "std" | "core", ..]
            ) =>
            {
                return Err(
                    "glob import from std or core can bind include macros: name imports explicitly"
                        .into(),
                );
            }
            ":" if path.is_empty() => path.push(""),
            ":" => {}
            "as" => {
                alias = items.next().map(ident);
            }
            "{" => groups.push(path.len()),
            "," | "}" | ";" => {
                let depth = groups.last().copied().unwrap_or(0);
                if !closed_group && path.len() > depth {
                    check_binding(&path, alias.take(), daemon)?;
                }
                path.truncate(depth);
                if token == "}" {
                    groups.pop();
                }
                if token == ";" {
                    return Ok(());
                }
            }
            _ => path.push(ident(token)),
        }
        closed_group = token == "}";
    }
    Err("unresolved macro import".into())
}

fn include_literal<'a>(tokens: &[&'a str]) -> Option<&'a str> {
    let literal = match tokens {
        [_, _, _, arg, ")" | "]" | "}", ..] | [_, _, _, arg, ",", ")" | "]" | "}", ..] => *arg,
        _ => return None,
    };
    Some(literal)
}

fn plain_path<'a>(tokens: &[&'a str]) -> Option<&'a str> {
    include_literal(tokens)?
        .strip_prefix('"')?
        .strip_suffix('"')
        .filter(|s| !s.contains('\\'))
}

// Keep Rust identifiers and delimiters separate. Whitespace, nested comments,
// raw identifiers and strings must not hide or impersonate a declaration.
fn module_tokens(mut text: &str) -> Result<Vec<&str>, String> {
    let mut tokens = Vec::new();
    while !text.is_empty() {
        if text.starts_with("//") {
            text = text.split_once('\n').map_or("", |(_, rest)| rest);
            continue;
        }
        if text.starts_with("/*") {
            let mut depth = 1;
            text = &text[2..];
            while depth > 0 {
                let i = text.find(['*', '/']).ok_or("unclosed module comment")?;
                text = &text[i..];
                if text.starts_with("/*") {
                    depth += 1;
                    text = &text[2..];
                } else if text.starts_with("*/") {
                    depth -= 1;
                    text = &text[2..];
                } else {
                    text = &text[1..];
                }
            }
            continue;
        }
        let c = text.chars().next().unwrap();
        if c.is_whitespace() {
            text = &text[c.len_utf8()..];
            continue;
        }
        let ident = |c: char| c.is_alphanumeric() || c == '_';
        let end = if c == '\'' && text.as_bytes().get(2) == Some(&b'\'') {
            3
        } else if c == '"' {
            let mut chars = text.char_indices().skip(1);
            loop {
                match chars.next().ok_or("unclosed module string")? {
                    (i, '"') => break i + 1,
                    (_, '\\') => {
                        chars.next();
                    }
                    _ => {}
                }
            }
        } else if let Some(rest) = ["r", "br", "cr"]
            .iter()
            .find_map(|prefix| text.strip_prefix(prefix))
            && rest.trim_start_matches('#').starts_with('"')
        {
            let hashes = &rest[..rest.find('"').unwrap()];
            let body = &rest[hashes.len() + 1..];
            let close = format!("\"{hashes}");
            text.len() - body.len() + body.find(&close).ok_or("unclosed raw string")? + close.len()
        } else if ident(c) {
            let word = text.strip_prefix("r#").unwrap_or(text);
            text.len() - word.trim_start_matches(ident).len()
        } else {
            c.len_utf8()
        };
        let (token, rest) = text.split_at(end);
        tokens.push(token);
        text = rest;
    }
    Ok(tokens)
}

fn sources(
    root: &Path,
    paths: &[PathBuf],
    owner: &str,
    test: bool,
    table: &Table,
    meta: &Value,
) -> Result<(), String> {
    let packages = meta["packages"].as_array().unwrap();
    let row = table
        .rows
        .iter()
        .find(|r| r.members.iter().any(|m| m == owner))
        .ok_or("missing owner")?;
    // Dep-info of a linked unit also lists what its packages are made of.
    // The graph check has already held each package to its own row.
    let mut allowed: BTreeSet<&String> = row.allowed.union(&row.below).collect();
    if test {
        for name in &row.tests {
            allowed.insert(name);
            for other in table.rows.iter().filter(|r| r.members.contains(name)) {
                allowed.extend(&other.allowed);
            }
        }
    }
    for path in paths {
        // Workspace discovery already ruled out Rust references to the lock,
        // including those below cfg-inactive modules.
        if path == &root.join("Cargo.lock") {
            continue;
        }
        // Frozen data outside every package. Discovery refuses Rust in there.
        if table.data.iter().any(|(folder, packages)| {
            path.starts_with(root.join(folder))
                && packages.iter().any(|p| p == owner || allowed.contains(p))
        }) {
            continue;
        }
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
            && !allowed.iter().any(|name| *name == dependency)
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

#[test]
fn daemon_toolchain_paths() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target")
        .join(format!("macro-paths-{}", std::process::id()));
    let src = root.join("crates/mf-daemon/src/main.rs");
    std::fs::create_dir_all(src.parent().unwrap()).unwrap();
    std::fs::write(&src, "").unwrap();
    let root = root.canonicalize().unwrap();
    let src = src.canonicalize().unwrap();
    let unit = serde_json::json!({"src_path":src, "kind":["bin"]});
    let table = Table::parse(include_str!("../edges.toml")).unwrap();
    let mut failed = Vec::new();
    for (code, ok) in [
        ("std::thread_local! { static A: u8 = 0; }", true),
        (
            "fn f() { ::core::assert!(true); ::std::println!(); core::panic!() }",
            true,
        ),
        ("mf_air::paste!();", false),
        ("crate::x::format!();", false),
        ("crate::std::format!();", false),
        ("extern crate alloc as std;", false),
        ("mod std {}", false),
        ("r#macro_rules! format { () => {} }", false),
        ("mod mf_air {} use ::mf_air::*;", false),
        ("pub use ::std::fs::write;", true),
        ("pub struct r#core;", false),
        ("use mf_air as core;", false),
        ("use mf_air::{self as std};", false),
        (
            "pub mod x { pub use std::fmt::format; } use self::x::format;",
            false,
        ),
        (
            "pub mod x { pub fn format(){} } use self::x::format;",
            false,
        ),
        (
            "pub mod x { pub fn join(){} } use self::x::join as join_paths;",
            true,
        ),
        ("mod x {use super::*;}", true),
        ("mod x {} use self::x::*;", false),
    ] {
        std::fs::write(&src, code).unwrap();
        let result = bind_roots(&root, &unit, std::slice::from_ref(&src), &table);
        if result.is_ok() != ok {
            failed.push((code, result));
        }
    }
    std::fs::remove_dir_all(root).unwrap();
    assert!(failed.is_empty(), "{failed:?}");
}

#[test]
fn workspace_input_syntax() {
    let binding = r#"#[path = "verify/mod.rs"] pub mod mf_verify;"#;
    let tokens = module_tokens(binding).unwrap();
    assert!(check_input_syntax(&tokens, true).is_ok());
    assert!(check_input_syntax(&tokens, false).is_err());
    for (text, ok) in [
        ("use crate::helpers::*;", true),
        ("use ::core::{fmt::{self, *}};", false),
        ("use {std::io::*, crate::helpers::*};", false),
        (
            "macro_rules! m { ($m:meta) => {#[$m] pub struct S;} } mod next;",
            true,
        ),
        (r#"macro_rules! m { () => {"mod use include"} }"#, true),
        ("macro_rules! m { () => {{r#use x;}} }", false),
        (
            "macro_rules! m { ($x:ident) => {extern /* gap */ crate x;} }",
            false,
        ),
        ("use std::{fs::read, io::Write};", true),
        ("use std::{include as load};", false),
        ("use std::r#include_str;", false),
        ("use crate::read as include_bytes;", false),
        ("#[cfg_attr(any(), allow(dead_code))] mod a;", true),
        (
            r#"#[cfg_attr(any(), cfg_attr(all(), path="dir"))] mod a {}"#,
            false,
        ),
        (r#"#[r#cfg_attr(all(), r#path="dir")] mod a {}"#, false),
        (r#"std::include_str!("Cargo.lock")"#, true),
        (r#"::core::include_bytes!("Cargo.lock")"#, true),
        (r#"crate::std::include!("file.rs")"#, false),
        (r#"other::include_str!("Cargo.lock")"#, false),
    ] {
        let tokens = module_tokens(text).unwrap();
        assert_eq!(check_input_syntax(&tokens, false).is_ok(), ok, "{text}");
    }
}
