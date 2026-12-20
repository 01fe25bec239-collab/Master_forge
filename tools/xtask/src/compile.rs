//! Verify actual build products and compile module roots in isolation. The
//! compiler resolves aliases, re-exports, calls, macros and included code.
use crate::{cargo, edges::Table};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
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
    let mut roles = InputRoles::default();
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
        sources(root, &paths, name, table, meta)?;
        if name == "mf-daemon" {
            built.daemon_inputs.extend(bind_roots(
                root,
                &msg["target"],
                &paths,
                table,
                &mut roles,
            )?);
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
    roles: &mut InputRoles,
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
    let mut declarations = Declarations::default();
    declarations.modules.insert(Vec::new());
    let mut invalid_call = None;
    roles.record(&src, true)?;
    let mut pending = vec![(src.clone(), src.parent().unwrap().to_owned(), Vec::new())];
    while let Some((file, dir, scope)) = pending.pop() {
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
        let mut dirs = vec![(dir, scope, true)];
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
            let (dir, scope, direct) = dirs.last().unwrap();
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
                invalid_call.get_or_insert_with(|| {
                    fail("expected a listed macro by bare name or std/core path")
                });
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
                        let mut child = scope.clone();
                        let module = i >= 2 && tokens[i - 2] == "mod";
                        if module {
                            let name = ident(tokens[i - 1]);
                            next.push(name);
                            child.push(name.to_owned());
                        }
                        dirs.push((next, child, *direct && module));
                    }
                    depth += 1;
                }
                "]" | ")" | "}" => {
                    depth -= 1;
                    if let Some((at, first)) = attribute
                        && at == depth
                    {
                        check_attribute(&tokens[first..i]).map_err(fail)?;
                        attribute = None;
                    }
                    if token == "}" {
                        dirs.pop();
                    }
                }
                "fn" | "const" | "static" | "struct" | "enum" | "type" | "trait"
                    if *direct && depth + 1 == dirs.len() =>
                {
                    if let Some(item) = item {
                        let mut path = scope.clone();
                        path.push(ident(item).to_owned());
                        declarations.items.insert(path);
                    }
                }
                _ if name == "macro_rules" && rest.get(1) == Some(&"!") => {
                    return Err(fail("macro_rules! is forbidden in daemon targets"));
                }
                "macro_use" if attribute.is_some() => {
                    return Err(fail("#[macro_use] is forbidden in daemon targets"));
                }
                "use" if rest.get(1) != Some(&"<") => {
                    check_use(&rest[1..], scope, &mut declarations).map_err(|e| fail(&e))?;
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
                    if let Ok(child) = file.parent().unwrap().join(literal).canonicalize() {
                        let rust = name == "include";
                        if rust && child == root.join("Cargo.lock") {
                            return Err(fail("Cargo.lock is data only"));
                        }
                        roles.record(&child, rust)?;
                        if !rust || !paths.contains(&child) {
                            continue;
                        }
                        if restricted.values().flatten().any(|entry| entry == &child)
                            || child == lib
                        {
                            return Err(fail("include! cannot rebind a restricted module root"));
                        }
                        pending.push((
                            child.clone(),
                            child.parent().unwrap().to_owned(),
                            scope.clone(),
                        ));
                    }
                }
                "mod" => {
                    let Some(&name) = rest.get(1) else {
                        return Err(fail("unresolved module"));
                    };
                    let name = ident(name);
                    let mut module = scope.clone();
                    module.push(name.to_owned());
                    if *direct && depth + 1 == dirs.len() {
                        declarations.modules.insert(module.clone());
                    }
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
                        roles.record(entry, true)?;
                        pending.push((entry.clone(), dir, module));
                    } else if rest.get(2) == Some(&";") {
                        let base = dir.join(name);
                        for child in [base.with_extension("rs"), base.join("mod.rs")] {
                            if let Ok(child) = child.canonicalize() {
                                roles.record(&child, true)?;
                                if paths.contains(&child) {
                                    pending.push((child, base.clone(), module.clone()));
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
    declarations.check()?;
    if let Some(error) = invalid_call {
        return Err(error);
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
fn check_attribute(tokens: &[&str]) -> Result<(), &'static str> {
    let Some((name, args)) = tokens.split_first() else {
        return Err("missing attribute");
    };
    let name = ident(name);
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
            check_attribute(part)?;
        }
    }
    Ok(())
}

#[derive(Default)]
struct InputRoles {
    rust: BTreeSet<PathBuf>,
    data: BTreeSet<PathBuf>,
}

impl InputRoles {
    fn record(&mut self, path: &Path, rust: bool) -> Result<(), String> {
        let (own, other) = if rust {
            (&mut self.rust, &self.data)
        } else {
            (&mut self.data, &self.rust)
        };
        if other.contains(path) {
            return Err(format!(
                "file used as both Rust and data: {}",
                path.display()
            ));
        }
        own.insert(path.to_owned());
        Ok(())
    }
}

// Resolve only literal module declarations and directly declared items. Never
// follow a use alias or infer macros from another crate's exported names.
#[derive(Default)]
struct Declarations {
    modules: BTreeSet<Vec<String>>,
    items: BTreeSet<Vec<String>>,
    imports: Vec<(Vec<String>, String)>,
}

impl Declarations {
    fn import(
        &mut self,
        scope: &[String],
        path: &[&str],
        alias: Option<&str>,
    ) -> Result<(), String> {
        let path = match path {
            [prefix @ .., "self"] if !prefix.is_empty() => prefix,
            _ => path,
        };
        let leaf = *path.last().ok_or("empty macro import")?;
        let bound = alias.unwrap_or(leaf);
        if matches!(bound, "std" | "core") {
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
        if leaf != "*"
            && (matches!(path, ["std" | "core", ..] | ["", "std" | "core", ..])
                || ![TOOLCHAIN_MACROS, DERIVES, ATTRIBUTES]
                    .iter()
                    .any(|list| listed(list, bound)))
        {
            return Ok(());
        }
        let mut local = scope.to_vec();
        let mut rest = path;
        match rest {
            ["crate", tail @ ..] => {
                local.clear();
                rest = tail;
            }
            ["self", tail @ ..] => rest = tail,
            ["super", ..] => {
                while let ["super", tail @ ..] = rest {
                    local.pop().ok_or("macro import outside crate")?;
                    rest = tail;
                }
            }
            _ if leaf == "*" => {}
            _ => return Err(format!("macro import {} is not allowed", path.join("::"))),
        }
        local.extend(rest.iter().map(|s| (*s).to_owned()));
        self.imports.push((local, path.join("::")));
        Ok(())
    }

    fn check(&self) -> Result<(), String> {
        for (local, path) in &self.imports {
            if let Some((leaf, module)) = local.split_last() {
                if leaf == "*" {
                    if !self.modules.contains(module) {
                        return Err(format!("macro glob outside a declared module: {path}"));
                    }
                } else if !self.items.contains(local) {
                    return Err(format!("macro import is not a direct local item: {path}"));
                }
            }
        }
        Ok(())
    }
}

// Keep the prefix at each brace so aliases and nested use groups are checked
// against the imported item, even when it is renamed to an unrelated name.
fn check_use(
    tokens: &[&str],
    scope: &[String],
    declarations: &mut Declarations,
) -> Result<(), String> {
    let mut path = Vec::new();
    let mut groups = Vec::new();
    let mut items = tokens.iter().copied();
    let mut closed_group = false;
    let mut alias = None;
    while let Some(token) = items.next() {
        match token {
            ":" if path.is_empty() => path.push(""),
            ":" => {}
            "as" => {
                alias = items.next().map(ident);
            }
            "{" => groups.push(path.len()),
            "," | "}" | ";" => {
                let depth = groups.last().copied().unwrap_or(0);
                if !closed_group && path.len() > depth {
                    declarations.import(scope, &path, alias.take())?;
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

fn plain_path<'a>(tokens: &[&'a str]) -> Option<&'a str> {
    let literal = match tokens {
        [_, _, _, arg, ")" | "]" | "}", ..] | [_, _, _, arg, ",", ")" | "]" | "}", ..] => *arg,
        _ => return None,
    };
    literal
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
    table: &Table,
    meta: &Value,
) -> Result<(), String> {
    let packages = meta["packages"].as_array().unwrap();
    let row = table
        .rows
        .iter()
        .find(|r| r.members.iter().any(|m| m == owner))
        .ok_or("missing owner")?;
    for path in paths {
        // The locked workspace graph is a reviewed build input. rustc rejects
        // it as Rust, and the daemon binding walk checks inactive includes too.
        if path == &root.join("Cargo.lock") {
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
        ("pub mod x { pub fn format(){} } use self::x::format;", true),
    ] {
        std::fs::write(&src, code).unwrap();
        let result = bind_roots(
            &root,
            &unit,
            std::slice::from_ref(&src),
            &table,
            &mut InputRoles::default(),
        );
        if result.is_ok() != ok {
            failed.push((code, result));
        }
    }
    std::fs::remove_dir_all(root).unwrap();
    assert!(failed.is_empty(), "{failed:?}");
}
