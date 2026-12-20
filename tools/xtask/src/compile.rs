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

fn artifacts(root: &Path, table: &Table, meta: &Value, profile: &str) -> Result<Artifacts, String> {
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
    let mut built = Artifacts::default();
    let daemon = table
        .rows
        .iter()
        .find(|row| row.members.iter().any(|m| m == "mf-daemon"))
        .ok_or("no daemon row")?;
    let mut targets = Vec::new();
    let mut dependencies = BTreeSet::new();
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
        if name == "mf-daemon" {
            targets.push((msg["target"].clone(), paths));
        } else if daemon.allowed.contains(name) {
            dependencies.extend(paths);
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
    // Collect exports before resolving imports, irrespective of Cargo message order.
    let macros = macro_names(dependencies)?;
    for (unit, paths) in targets {
        built
            .daemon_inputs
            .extend(bind_roots(root, &unit, &paths, table, &macros)?);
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
    macros: &BTreeSet<String>,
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
            match token {
                "[" | "(" | "{" => {
                    if token == "[" && i > 0 && matches!(tokens[i - 1], "#" | "!") {
                        attribute = Some(depth);
                    }
                    if token == "{" {
                        let mut next = dirs.last().unwrap().clone();
                        if i >= 2 && tokens[i - 2] == "mod" {
                            next.push(tokens[i - 1]);
                        }
                        dirs.push(next);
                    }
                    depth += 1;
                }
                "]" | ")" | "}" => {
                    depth -= 1;
                    if attribute == Some(depth) {
                        attribute = None;
                    }
                    if token == "}" {
                        dirs.pop();
                    }
                }
                "macro_rules" if rest.get(1) == Some(&"!") => {
                    return Err(fail("macro_rules! is forbidden in daemon targets"));
                }
                "macro_use" if attribute.is_some() => {
                    return Err(fail("#[macro_use] is forbidden in daemon targets"));
                }
                "use" if rest.get(1) != Some(&"<") => {
                    check_use(&rest[1..], macros).map_err(|e| fail(&e))?;
                }
                "path" if attribute.is_some() && rest.get(1) == Some(&"=") => {
                    if file != lib
                        || depth != 1
                        || i < 2
                        || approved_binding(&tokens[i - 2..]).is_none()
                    {
                        return Err(fail("unapproved #[path]"));
                    }
                }
                "include" | "include_str" | "include_bytes" if rest.get(1) == Some(&"!") => {
                    let literal = plain_path(rest).ok_or_else(|| {
                        fail("expected a plain string literal path without escapes or raw strings")
                    })?;
                    if token != "include" {
                        continue;
                    }
                    if let Ok(child) = file.parent().unwrap().join(literal).canonicalize()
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
                        let base = dirs.last().unwrap().join(name);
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

fn macro_names(files: BTreeSet<PathBuf>) -> Result<BTreeSet<String>, String> {
    let mut names: BTreeSet<_> = TOOLCHAIN_MACROS
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    for file in files {
        let bytes = std::fs::read(&file).map_err(|e| e.to_string())?;
        let Ok(text) = std::str::from_utf8(&bytes) else {
            continue;
        };
        if !text.contains("macro_export") {
            continue;
        }
        let tokens = module_tokens(text)?;
        let mut export = false;
        for (i, token) in tokens.iter().enumerate() {
            match *token {
                "macro_export" => export = true,
                "macro_rules" if export => {
                    if let ["macro_rules", "!", name, ..] = &tokens[i..] {
                        names.insert((*name).to_owned());
                    }
                    export = false;
                }
                ";" | "{" | "}" => export = false,
                _ => {}
            }
        }
    }
    Ok(names)
}

// Keep the prefix at each brace so aliases and nested use groups are checked
// against the imported item, even when it is renamed to an unrelated name.
fn check_use(tokens: &[&str], macros: &BTreeSet<String>) -> Result<(), String> {
    let mut path = Vec::new();
    let mut groups = Vec::new();
    let mut items = tokens.iter().copied();
    let mut closed_group = false;
    while let Some(token) = items.next() {
        match token {
            ":" => {}
            "as" => {
                items.next();
            }
            "{" => groups.push(path.len()),
            "," | "}" | ";" => {
                let depth = groups.last().copied().unwrap_or(0);
                if !closed_group && path.len() > depth {
                    let leaf = match path.as_slice() {
                        [.., parent, "self"] => *parent,
                        [.., leaf] => *leaf,
                        [] => unreachable!(),
                    };
                    if leaf == "*" && !matches!(path.first(), Some(&"super" | &"self" | &"crate")) {
                        return Err(format!(
                            "external glob may import macros: {}",
                            path.join("::")
                        ));
                    }
                    if macros.contains(leaf) {
                        return Err(format!("macro import {} is not allowed", path.join("::")));
                    }
                }
                path.truncate(depth);
                if token == "}" {
                    groups.pop();
                }
                if token == ";" {
                    return Ok(());
                }
            }
            _ => path.push(token),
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
        tokens.push(if token.contains('"') {
            token
        } else {
            token.strip_prefix("r#").unwrap_or(token)
        });
        text = rest;
    }
    Ok(tokens)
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
