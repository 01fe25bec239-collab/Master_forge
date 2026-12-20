//! Licence checks for the product, resolved dependencies and non-Cargo inputs.
//! User engines and separate programs are never built or opened during discovery.
use serde_json::Value;
use std::{fs, path::Path};

fn policy(role: &str, licence: &str, notice: bool) -> Result<(), &'static str> {
    if licence.trim().is_empty() || matches!(licence, "NONE" | "NOASSERTION") {
        return Err("declare the licence");
    }
    match role {
        "source" | "sdk" | "plugin" if licence == "MIT OR Apache-2.0" => Ok(()),
        "template" | "output" if matches!(licence, "0BSD" | "MIT-0") => Ok(()),
        "process" | "user-engine" => Ok(()),
        _ if licence.to_ascii_uppercase().contains("GPL") => {
            Err("share-alike code is forbidden in the product and copied outputs")
        }
        "library" if !notice => Err("supply the third-party licence notice"),
        "library"
            if matches!(
                licence,
                "MIT"
                    | "Apache-2.0"
                    | "Zlib"
                    | "0BSD"
                    | "MIT-0"
                    | "BSD-2-Clause"
                    | "BSD-3-Clause"
                    | "MIT OR Apache-2.0"
                    | "MIT/Apache-2.0"
                    | "Apache-2.0 OR MIT"
                    | "Unlicense OR MIT"
                    | "(MIT OR Apache-2.0) AND Unicode-3.0"
                    | "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT"
                    | "CC0-1.0 OR Apache-2.0 OR Apache-2.0 WITH LLVM-exception"
                    | "CC0-1.0 OR MIT-0 OR Apache-2.0"
            ) =>
        {
            Ok(())
        }
        "template" | "output" => Err("use 0BSD or MIT-0 for copied templates"),
        "source" | "sdk" | "plugin" => Err("use MIT OR Apache-2.0 for product source"),
        _ => Err("unreviewed licence or use, review the component before including it"),
    }
}

fn inventory(text: &str) -> Vec<String> {
    let Ok(doc) = toml::from_str::<toml::Table>(text) else {
        return vec!["invalid licence inventory".into()];
    };
    let Some(records) = doc.get("component").and_then(|v| v.as_array()) else {
        return vec!["missing component list".into()];
    };
    let mut reasons = Vec::new();
    for rec in records {
        let get = |key: &str| {
            rec.get(key)
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .trim()
        };
        let name = get("name");
        let role = get("role");
        if name.is_empty()
            || !matches!(
                (role, get("use")),
                ("process", "separate-process")
                    | ("user-engine", "user-engine")
                    | ("library", "linked")
                    | ("template", "output")
            )
        {
            reasons.push(format!(
                "{name}: incompatible component role {role} and use {}",
                get("use")
            ));
        } else if let Err(e) = policy(role, get("license"), !get("notice").is_empty()) {
            reasons.push(format!("{name}: {e}"));
        }
    }
    reasons
}

fn notices(dir: &Path) -> bool {
    fs::read_dir(dir).is_ok_and(|entries| {
        entries.flatten().any(|entry| {
            let name = entry.file_name().to_string_lossy().to_ascii_uppercase();
            ["LICENSE", "LICENCE", "COPYING", "UNLICENSE"]
                .iter()
                .any(|p| name.starts_with(p))
                && fs::read(entry.path()).is_ok_and(|b| b.iter().any(|c| !c.is_ascii_whitespace()))
        })
    })
}

// Scan only the product tree. An external component declaration can never
// reclassify an in-tree source file as a separate program or a user engine.
fn scan(dir: &Path, template: bool, reasons: &mut Vec<String>) -> std::io::Result<()> {
    for item in fs::read_dir(dir)? {
        let item = item?;
        let path = item.path();
        let name = item.file_name();
        if item.file_type()?.is_symlink() {
            reasons.push(format!(
                "review symlink {} before distributing",
                path.display()
            ));
            continue;
        }
        if item.file_type()?.is_dir() {
            if name != "target" && name != "node_modules" && name != "__pycache__" {
                scan(
                    &path,
                    template || name == "templates" || name == "template",
                    reasons,
                )?;
            }
            continue;
        }
        let mut licences = Vec::new();
        let bytes = fs::read(&path)?;
        let Ok(text) = std::str::from_utf8(&bytes) else {
            if template {
                reasons.push(format!("{}: template licence unavailable", path.display()));
            }
            continue;
        };
        if name == "Cargo.toml" {
            if let Ok(doc) = toml::from_str::<toml::Table>(text)
                && let Some(l) = doc
                    .get("package")
                    .and_then(|p| p.get("license"))
                    .and_then(|v| v.as_str())
            {
                licences.push(l.to_string());
            }
        } else if name == "package.json" {
            let licence = serde_json::from_str::<Value>(text)
                .ok()
                .and_then(|v| v["license"].as_str().map(str::to_owned));
            licences.push(licence.unwrap_or_default());
        }
        for line in text.lines() {
            let line = line.trim_start_matches([' ', '\t', '/', '#', '*', ';', '<', '!', '-']);
            if let Some(l) = line.strip_prefix("SPDX-License-Identifier:") {
                licences.push(
                    l.trim_end_matches("*/")
                        .trim_end_matches("-->")
                        .trim()
                        .to_owned(),
                );
            }
            if line
                .to_ascii_uppercase()
                .starts_with("GNU GENERAL PUBLIC LICENSE")
            {
                licences.push("GPL".into());
            }
        }
        if template && licences.is_empty() {
            licences.push(String::new());
        }
        for l in licences {
            if let Err(e) = policy(if template { "template" } else { "source" }, &l, false) {
                reasons.push(format!("{} ({l}): {e}", path.display()));
            }
        }
    }
    Ok(())
}

pub fn check(root: &Path, meta: &Value) -> Result<(), Vec<String>> {
    let file = root.join("tools/xtask/licences.toml");
    let mut reasons = inventory(&fs::read_to_string(file).map_err(|e| vec![e.to_string()])?);
    for (file, title) in [
        ("LICENSE", "Apache License"),
        ("LICENSE-MIT", "Permission is hereby granted"),
    ] {
        if !fs::read_to_string(root.join(file)).is_ok_and(|s| s.contains(title)) {
            reasons.push(format!("restore the product licence in {file}"));
        }
    }
    for p in meta["packages"]
        .as_array()
        .filter(|p| !p.is_empty())
        .ok_or_else(|| vec!["missing package inventory".to_string()])?
    {
        let own = p["source"].is_null();
        let role = if own { "source" } else { "library" };
        let notice = !own
            && p["manifest_path"]
                .as_str()
                .and_then(|s| Path::new(s).parent())
                .is_some_and(notices);
        let license = p["license"].as_str().unwrap_or_default();
        if let Err(e) = policy(role, license, notice) {
            reasons.push(format!("{} ({license}): {e}", p["name"]));
        }
    }
    for folder in [
        "crates",
        "tools",
        "sdk",
        "apps",
        "examples",
        "workers",
        "release",
        "schemas",
        "formal",
        "gates",
        "templates",
        "plugins",
        "outputs",
    ] {
        let path = root.join(folder);
        if path.exists()
            && let Err(e) = scan(&path, folder == "templates", &mut reasons)
        {
            reasons.push(format!("cannot inspect {folder}: {e}"));
        }
    }
    if reasons.is_empty() {
        Ok(())
    } else {
        Err(reasons)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn licence_boundaries() {
        for (role, licence, notice, ok) in [
            ("source", "MIT OR Apache-2.0", false, true),
            ("source", "MIT", false, false),
            ("source", "GPL-3.0-only", true, false),
            ("template", "0BSD", false, true),
            ("template", "MIT-0", false, true),
            ("template", "MIT", true, false),
            ("library", "MIT", true, true),
            ("library", "MIT", false, false),
            ("library", "Apache-2.0 OR MIT", true, true),
            ("library", "LGPL-3.0", true, false),
            ("library", "MPL-2.0", true, false),
            ("process", "GPL-3.0-only", true, true),
            ("user-engine", "GPL-3.0-only", false, true),
            ("output", "GPL-3.0-only", true, false),
            ("sdk", "GPL-3.0-only", true, false),
            ("plugin", "GPL-3.0-only", true, false),
            ("unknown", "MIT", true, false),
        ] {
            assert_eq!(
                policy(role, licence, notice).is_ok(),
                ok,
                "{role} {licence}"
            );
        }
    }
    #[test]
    fn exceptions_cannot_hide_embedded_code() {
        for role in ["process", "user-engine"] {
            let record = format!(
                "[[component]]\nrole='{role}'\nuse='sdk'\nname='fixture'\nlicense='GPL-3.0-only'"
            );
            assert!(!inventory(&record).is_empty());
        }
    }
}
