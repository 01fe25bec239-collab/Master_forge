//! Licence checks for the product, resolved dependencies and non-Cargo inputs.
//! User engines and separate programs are never built or opened during discovery.
use serde_json::Value;
use std::{fs, path::Path};

fn policy(role: &str, licence: &str, notice: bool) -> Result<(), &'static str> {
    let normalized = licence
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_uppercase();
    let licence = normalized.as_str();
    if licence.is_empty() || matches!(licence, "NONE" | "NOASSERTION") {
        return Err("declare the licence");
    }
    match role {
        "source" | "sdk" | "plugin" if licence == "MIT OR APACHE-2.0" => Ok(()),
        "template" | "output" if matches!(licence, "0BSD" | "MIT-0") => Ok(()),
        "process" | "user-engine" => Ok(()),
        _ if licence.contains("GPL") => {
            Err("share-alike code is forbidden in the product and copied outputs")
        }
        "library" if !notice => Err("supply the third-party licence notice"),
        "library"
            if matches!(
                licence,
                "MIT"
                    | "APACHE-2.0"
                    | "ZLIB"
                    | "0BSD"
                    | "MIT-0"
                    | "BSD-2-Clause"
                    | "BSD-3-Clause"
                    | "MIT OR APACHE-2.0"
                    | "MIT/APACHE-2.0"
                    | "APACHE-2.0 OR MIT"
                    | "UNLICENSE OR MIT"
                    | "(MIT OR APACHE-2.0) AND UNICODE-3.0"
                    | "APACHE-2.0 WITH LLVM-EXCEPTION OR APACHE-2.0 OR MIT"
                    | "CC0-1.0 OR APACHE-2.0 OR APACHE-2.0 WITH LLVM-EXCEPTION"
                    | "CC0-1.0 OR MIT-0 OR APACHE-2.0"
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

// Only document names qualify. A source such as LICENSE.rs still needs a licence.
fn notice_document(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let name = name.to_ascii_uppercase();
    let stem = [".TXT", ".MD", ".RST"]
        .iter()
        .find_map(|ext| name.strip_suffix(ext))
        .unwrap_or(&name);
    ["LICENSE", "LICENCE", "COPYING", "NOTICE", "UNLICENSE"]
        .iter()
        .any(|prefix| {
            stem.strip_prefix(prefix).is_some_and(|suffix| {
                suffix.is_empty()
                    || suffix.strip_prefix(['-', '_']).is_some_and(|label| {
                        !label.is_empty()
                            && label.split('.').skip(1).all(|part| {
                                !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit())
                            })
                    })
            })
        })
}

fn notice_name(path: &Path) -> bool {
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_uppercase();
    ["LICENSE", "LICENCE", "COPYING", "NOTICE", "UNLICENSE"]
        .iter()
        .any(|prefix| name.starts_with(prefix))
}

// Use the same strict decoding for discovery and for checking the contents.
fn decode(bytes: &[u8]) -> Option<String> {
    let (input, decode_unit) = match bytes {
        [0xff, 0xfe, data @ ..] => (data, u16::from_le_bytes as fn([u8; 2]) -> u16),
        [0xfe, 0xff, data @ ..] => (data, u16::from_be_bytes as fn([u8; 2]) -> u16),
        _ => return std::str::from_utf8(bytes).ok().map(str::to_owned),
    };
    let (pairs, tail) = input.as_chunks::<2>();
    if !tail.is_empty() {
        return None;
    }
    char::decode_utf16(pairs.iter().copied().map(decode_unit))
        .collect::<Result<_, _>>()
        .ok()
}

fn notices(dir: &Path) -> bool {
    fs::read_dir(dir).is_ok_and(|entries| {
        entries.flatten().any(|entry| {
            notice_document(&entry.path())
                && fs::read(entry.path())
                    .ok()
                    .and_then(|bytes| decode(&bytes))
                    .is_some_and(|s| !s.trim_matches(preamble).is_empty())
        })
    })
}

fn preamble(c: char) -> bool {
    c.is_whitespace() || c == '\u{feff}'
}

// Scan only the product tree. An external component declaration can never
// reclassify an in-tree source file as a separate program or a user engine.
fn scan(
    dir: &Path,
    inherited: &str,
    members: &[&Path],
    reasons: &mut Vec<String>,
) -> std::io::Result<()> {
    scan_component(dir, inherited, None, members, reasons)
}

fn scan_component(
    dir: &Path,
    inherited: &str,
    component: Option<&Path>,
    members: &[&Path],
    reasons: &mut Vec<String>,
) -> std::io::Result<()> {
    let component = if ["Cargo.toml", "package.json", "pyproject.toml"]
        .iter()
        .any(|m| dir.join(m).is_file())
    {
        Some(dir)
    } else {
        component
    };
    let role = match dir.file_name().and_then(|n| n.to_str()) {
        _ if matches!(inherited, "template" | "output") => inherited,
        Some("template" | "templates") => "template",
        Some("outputs" | "output") => "output",
        Some("vendor" | "third_party" | "third-party") => "library",
        _ => inherited,
    };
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
                scan_component(&path, role, component, members, reasons)?;
            }
            continue;
        }
        let mut licences = Vec::new();
        let bytes = fs::read(&path)?;
        let Some(text) = decode(&bytes) else {
            if role != "source" || notice_name(&path) {
                reasons.push(format!("{}: unreadable licence text", path.display()));
            }
            continue;
        };
        let text = text.trim_start_matches(preamble);
        if name == "Cargo.toml" || name == "pyproject.toml" {
            if !members.contains(&path.as_path()) {
                let licence = toml::from_str::<toml::Table>(text).ok().and_then(|doc| {
                    doc.get(if name == "Cargo.toml" {
                        "package"
                    } else {
                        "project"
                    })?
                    .get("license")?
                    .as_str()
                    .map(str::to_owned)
                });
                licences.push(licence.unwrap_or_default());
            }
        } else if name == "package.json" {
            let licence = serde_json::from_str::<Value>(text)
                .ok()
                .and_then(|v| v["license"].as_str().map(str::to_owned));
            licences.push(licence.unwrap_or_default());
        }
        let mut lines = text
            .lines()
            .map(|line| {
                line.trim_start_matches(|c| {
                    preamble(c) || matches!(c, '/' | '#' | '*' | ';' | '<' | '!' | '-')
                })
            })
            .filter(|line| !line.is_empty());
        while let Some(line) = lines.next() {
            if let Some((label, expression)) = line.split_once(':')
                && label
                    .trim_end()
                    .eq_ignore_ascii_case("SPDX-License-Identifier")
            {
                let expression = if expression.trim().is_empty() {
                    lines.clone().next().unwrap_or_default()
                } else {
                    expression
                };
                licences.push(
                    expression
                        .trim_end_matches("*/")
                        .trim_end_matches("-->")
                        .trim()
                        .to_owned(),
                );
            }
            if !line.get(..3).is_some_and(|s| s.eq_ignore_ascii_case("GNU")) {
                continue;
            }
            // The longest heading spans five words and may wrap across lines.
            let upper = std::iter::once(line)
                .chain(lines.clone())
                .flat_map(str::split_whitespace)
                .take(5)
                .collect::<Vec<_>>()
                .join(" ")
                .to_ascii_uppercase();
            if [
                "GNU GENERAL PUBLIC LICENSE",
                "GNU AFFERO GENERAL PUBLIC LICENSE",
                "GNU LESSER GENERAL PUBLIC LICENSE",
                "GNU LIBRARY GENERAL PUBLIC LICENSE",
            ]
            .iter()
            .any(|title| upper.starts_with(title))
            {
                licences.push("GPL".into());
            }
        }
        if role != "source" && licences.is_empty() && !notice_document(&path) {
            licences.push(String::new());
        }
        for l in licences {
            if let Err(e) = policy(
                role,
                &l,
                role == "library" && notices(component.unwrap_or(dir)),
            ) {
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
    let mut manifests = Vec::new();
    for p in meta["packages"]
        .as_array()
        .filter(|p| !p.is_empty())
        .ok_or_else(|| vec!["missing package inventory".to_string()])?
    {
        let own = meta["workspace_members"]
            .as_array()
            .is_some_and(|ids| ids.contains(&p["id"]));
        if own && let Some(path) = p["manifest_path"].as_str() {
            manifests.push(Path::new(path));
        }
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
            && let Err(e) = scan(&path, "source", &manifests, &mut reasons)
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
            ("library", "mit  or\tapache-2.0", true, true),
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

#[test]
fn filesystem_notices() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target")
        .join(format!("notice-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let mut failed = vec![];
    for (dir, file, body, ok) in [
        ("sdk", "LICENSE", "GNU AFFERO GENERAL PUBLIC LICENSE", false),
        ("sdk", "LICENSE", "GNU LESSER GENERAL PUBLIC LICENSE", false),
        (
            "sdk",
            "LICENSE",
            "GNU LIBRARY GENERAL PUBLIC LICENSE",
            false,
        ),
        (
            "sdk",
            "file.rs",
            "// spdx-license-identifier: GPL-3.0-only",
            false,
        ),
        ("sdk", "Cargo.toml", "[package]\nname='unclassified'", false),
        (
            "sdk",
            "Cargo.toml",
            "[package]\nlicense.workspace=true",
            false,
        ),
        (
            "outputs",
            "example.rs",
            "// SPDX-License-Identifier: MIT-0",
            true,
        ),
        (
            "outputs",
            "example.rs",
            "// SPDX-License-Identifier: 0BSD",
            true,
        ),
        (
            "outputs",
            "example.rs",
            "// SPDX-License-Identifier: GPL-3.0-only",
            false,
        ),
        ("outputs", "example.rs", "// unclassified", false),
    ] {
        fs::create_dir_all(root.join(dir)).unwrap();
        let path = root.join(dir).join(file);
        fs::write(&path, body).unwrap();
        let mut errors = vec![];
        scan(&root, "source", &[], &mut errors).unwrap();
        if errors.is_empty() != ok {
            failed.push(body);
        }
        fs::remove_file(path).unwrap();
    }
    fs::remove_dir_all(root).unwrap();
    assert!(failed.is_empty(), "{failed:?}");
}

#[test]
fn licence_preambles() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target")
        .join(format!("preambles-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let mut missed = Vec::new();
    for title in [
        "GNU GENERAL PUBLIC LICENSE",
        "GNU AFFERO GENERAL PUBLIC LICENSE",
        "GNU LESSER GENERAL PUBLIC LICENSE",
        "GNU LIBRARY GENERAL PUBLIC LICENSE",
        "// SPDX-License-Identifier: GPL-3.0-only",
        "/* SPDX-License-Identifier: AGPL-3.0-only */",
    ] {
        for prefix in ["\u{feff}", "\u{feff}  \t", "  \u{feff}\u{2002}"] {
            let body = format!("{prefix}{}", title.to_ascii_lowercase());
            fs::write(dir.join("LICENSE"), &body).unwrap();
            let mut errors = Vec::new();
            scan(&dir, "source", &[], &mut errors).unwrap();
            if !errors.iter().any(|e| e.contains("share-alike")) {
                missed.push(body);
            }
        }
    }
    fs::remove_dir_all(dir).unwrap();
    assert!(missed.is_empty(), "{missed:?}");
}

#[test]
fn vendor_notices_and_copied_outputs() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target")
        .join(format!("vendor-{}", std::process::id()));
    let mut failed = Vec::new();
    for folder in [
        "vendor",
        "templates/vendor",
        "outputs/vendor",
        "template/nested/third-party",
        "output/nested/third_party",
    ] {
        let dir = root.join(folder);
        fs::create_dir_all(&dir).unwrap();
        for notice in ["LICENSE", "COPYING", "NOTICE", "License-MIT.txt"] {
            fs::write(
                dir.join(notice),
                fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../LICENSE-MIT")).unwrap(),
            )
            .unwrap();
            fs::write(dir.join("file.rs"), "// SPDX-License-Identifier: MIT").unwrap();
            let mut errors = Vec::new();
            scan(&root, "source", &[], &mut errors).unwrap();
            if folder == "vendor" && !errors.is_empty()
                || folder != "vendor"
                    && !errors
                        .iter()
                        .any(|e| e.contains("file.rs") && e.contains("0BSD"))
            {
                failed.push((folder, notice, errors));
            }
            fs::remove_file(dir.join(notice)).unwrap();
        }
        fs::remove_dir_all(&root).unwrap();
    }
    assert!(failed.is_empty(), "{failed:?}");
}

#[test]
fn notice_names_do_not_exempt_source() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target")
        .join(format!("notice-check-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("LICENSE"), "GNU GENERAL PUBLIC LICENSE").unwrap();
    fs::write(root.join("NOTICE.rs"), "fn main(){}").unwrap();
    let mut errors = Vec::new();
    scan(&root, "library", &[], &mut errors).unwrap();
    fs::remove_dir_all(&root).unwrap();
    assert!(errors.iter().any(|e| e.contains("share-alike")));
    assert!(
        errors
            .iter()
            .any(|e| e.contains("NOTICE.rs") && e.contains("declare"))
    );
}

#[test]
fn encoded_notices_and_sources() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target")
        .join(format!("encoding-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let mut missed = Vec::new();
    for name in ["NOTICE", "source.rs"] {
        for label in [
            "GNU GENERAL PUBLIC LICENSE",
            "GNU AFFERO GENERAL PUBLIC LICENSE",
            "GNU LESSER GENERAL PUBLIC LICENSE",
            "GNU LIBRARY GENERAL PUBLIC LICENSE",
            "// SPDX-License-Identifier: GPL-3.0-only",
        ] {
            for sep in [" ", "  \t  ", "\u{2002}", "\n"] {
                let text = format!("\u{feff}   {}", label.to_lowercase().replace(' ', sep));
                for (encoding, bytes) in [
                    ("utf8", text.as_bytes().to_vec()),
                    (
                        "le",
                        text.encode_utf16().flat_map(u16::to_le_bytes).collect(),
                    ),
                    (
                        "be",
                        text.encode_utf16().flat_map(u16::to_be_bytes).collect(),
                    ),
                ] {
                    fs::write(root.join(name), bytes).unwrap();
                    let mut errors = Vec::new();
                    scan(&root, "source", &[], &mut errors).unwrap();
                    if !errors.iter().any(|e| e.contains("share-alike")) {
                        missed.push((name, label, sep, encoding));
                    }
                }
            }
        }
        fs::remove_file(root.join(name)).unwrap();
    }
    fs::remove_dir_all(root).unwrap();
    assert!(missed.is_empty(), "{missed:?}");
}

#[test]
fn unreadable_notices() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target")
        .join(format!("unreadable-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    for (name, bytes) in [
        ("LICENSE-x", vec![0xff]),
        ("COPYING.txt", vec![0xff, 0xfe, 1]),
        ("NOTICE.old", vec![0xfe, 0xff, 0xd8, 0]),
    ] {
        fs::write(root.join(name), bytes).unwrap();
    }
    let mut errors = Vec::new();
    scan(&root, "source", &[], &mut errors).unwrap();
    fs::remove_dir_all(root).unwrap();
    assert_eq!(
        errors.iter().filter(|e| e.contains("unreadable")).count(),
        3
    );
}

#[test]
fn component_root_notices() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target")
        .join(format!("components-{}", std::process::id()));
    let mut failed = Vec::new();
    for (manifest, body) in [
        ("Cargo.toml", "[package]\nlicense='MIT'"),
        ("package.json", r#"{"license":"MIT"}"#),
        ("pyproject.toml", "[project]\nlicense='MIT'"),
    ] {
        let dir = root.join("sdk/vendor/p");
        let src = dir.join("src/nested");
        fs::create_dir_all(&src).unwrap();
        fs::write(dir.join(manifest), body).unwrap();
        fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../LICENSE-MIT"),
            dir.join("LICENSE"),
        )
        .unwrap();
        let check = || {
            let mut errors = Vec::new();
            scan(&root, "source", &[], &mut errors).unwrap();
            errors
        };
        fs::write(src.join("lib.rs"), "// SPDX-License-Identifier: MIT").unwrap();
        let errors = check();
        if !errors.is_empty() {
            failed.push((manifest, errors));
        }
        fs::write(
            src.join("lib.rs"),
            "// SPDX-License-Identifier: GPL-3.0-only",
        )
        .unwrap();
        assert!(
            check()
                .iter()
                .any(|e| e.contains("lib.rs") && e.contains("share-alike"))
        );
        fs::write(src.join("lib.rs"), "// SPDX-License-Identifier: MIT").unwrap();
        fs::write(src.join(manifest), body).unwrap();
        assert!(
            check()
                .iter()
                .any(|e| e.contains("third-party licence notice"))
        );
        fs::remove_dir_all(&root).unwrap();
    }
    assert!(failed.is_empty(), "{failed:?}");
}
