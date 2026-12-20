//! Licence checks for the product, resolved dependencies and non-Cargo inputs.
//! User engines and separate programs are never built or opened during discovery.
use serde_json::Value;
use std::{fs, path::Path};

fn normalize(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_uppercase()
}

fn policy(role: &str, licence: &str, notice: bool) -> Result<(), &'static str> {
    let normalized = normalize(licence);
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
            if [
                "MIT",
                "APACHE-2.0",
                "ZLIB",
                "0BSD",
                "MIT-0",
                "BSD-2-Clause",
                "BSD-3-Clause",
                "MIT OR APACHE-2.0",
                "MIT/APACHE-2.0",
                "APACHE-2.0 OR MIT",
                "UNLICENSE OR MIT",
                "(MIT OR APACHE-2.0) AND UNICODE-3.0",
                "APACHE-2.0 WITH LLVM-EXCEPTION OR APACHE-2.0 OR MIT",
                "CC0-1.0 OR APACHE-2.0 OR APACHE-2.0 WITH LLVM-EXCEPTION",
                "CC0-1.0 OR MIT-0 OR APACHE-2.0",
            ]
            .iter()
            .any(|allowed| normalize(allowed) == licence) =>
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

const MANIFESTS: [&str; 3] = ["Cargo.toml", "package.json", "pyproject.toml"];

fn manifest_licence(name: &str, text: &str) -> Option<String> {
    if name == "package.json" {
        return serde_json::from_str::<Value>(text).ok()?["license"]
            .as_str()
            .map(str::to_owned);
    }
    let doc = toml::from_str::<toml::Table>(text).ok()?;
    doc.get(if name == "Cargo.toml" {
        "package"
    } else {
        "project"
    })?
    .get("license")?
    .as_str()
    .map(str::to_owned)
}

fn matches_notice(text: &str, licence: &str) -> bool {
    let Some(first) = lines(text).next() else {
        return false;
    };
    let title = normalize(first);
    let id = normalize(licence);
    if let Some((label, value)) = title.split_once(':') {
        return label.trim() == "SPDX-LICENSE-IDENTIFIER" && value.trim() == id;
    }
    matches!(
        (id.as_str(), title.as_str()),
        ("MIT", "MIT LICENSE" | "THE MIT LICENSE (MIT)")
            | ("APACHE-2.0", "APACHE LICENSE" | "APACHE LICENSE 2.0")
            | (
                "BSD-2-CLAUSE",
                "BSD 2-CLAUSE LICENSE" | "BSD 2-CLAUSE \"SIMPLIFIED\" LICENSE"
            )
            | (
                "BSD-3-CLAUSE",
                "BSD 3-CLAUSE LICENSE" | "BSD 3-CLAUSE \"NEW\" OR \"REVISED\" LICENSE"
            )
            | ("ZLIB", "ZLIB LICENSE" | "ZLIB/LIBPNG LICENSE")
            | ("MIT-0", "MIT NO ATTRIBUTION")
            | ("0BSD", "BSD ZERO CLAUSE LICENSE" | "ZERO-CLAUSE BSD")
    )
}

fn lines(text: &str) -> impl Iterator<Item = &str> + Clone {
    text.split([
        '\n', '\r', '\u{85}', '\u{2028}', '\u{2029}', '\u{b}', '\u{c}',
    ])
    .map(|s| s.trim_matches(preamble))
    .filter(|s| !s.is_empty())
}

// Validate the entire expression even when an earlier alternative succeeds.
// AND binds tighter than OR. A slash is the legacy spelling of OR.
fn component_policy(
    role: &str,
    expression: &str,
    notice: impl Fn(&str) -> bool,
) -> Result<(), String> {
    if role == "source" || expression.trim().is_empty() {
        return policy(role, expression, true).map_err(str::to_owned);
    }
    let unsupported = || format!("unsupported licence expression {expression}");
    let text = expression.replace('/', " OR ");
    let mut words = text.split_whitespace();
    let mut accepted = false;
    let mut group = true;
    let mut errors = Vec::new();
    loop {
        let id = words.next().ok_or_else(unsupported)?;
        if !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'.'))
            || matches!(id.to_ascii_uppercase().as_str(), "AND" | "OR" | "WITH")
        {
            return Err(unsupported());
        }
        if let Err(reason) = policy(role, id, true) {
            group = false;
            errors.push(reason.to_owned());
        } else if role == "library" && !notice(id) {
            group = false;
            errors.push(format!(
                "missing notice for {id} (supply the third-party licence notice)"
            ));
        }
        match words.next().map(str::to_ascii_uppercase).as_deref() {
            Some("AND") => {}
            Some("OR") => {
                accepted |= group;
                group = true;
            }
            None => break,
            _ => return Err(unsupported()),
        }
    }
    if accepted || group {
        Ok(())
    } else {
        Err(errors.join(", "))
    }
}

fn matching_notice(dir: &Path, root: &Path, licence: &str) -> bool {
    dir.ancestors()
        .take_while(|p| p.starts_with(root))
        .any(|folder| {
            fs::read_dir(folder).is_ok_and(|entries| {
                entries.flatten().any(|entry| {
                    let path = entry.path();
                    notice_document(&path)
                        && !path.is_symlink()
                        && fs::read(&path)
                            .ok()
                            .and_then(|bytes| decode(&bytes))
                            .is_some_and(|text| matches_notice(&text, licence))
                })
            })
        })
}

// An explicit identifier is matched verbatim. A GNU heading may give
// only the family, or a version without an SPDX -only/-or-later suffix.
enum Declaration {
    Explicit(String),
    Heading(&'static str, String),
}

impl Declaration {
    fn id(&self) -> &str {
        match self {
            Self::Explicit(id) => id,
            Self::Heading(family, _) => family,
        }
    }

    fn matches(&self, option: &str) -> bool {
        let Self::Heading(family, suffix) = self else {
            return normalize(self.id()) == option;
        };
        let Some(number) = option
            .strip_prefix(family)
            .and_then(|s| s.strip_prefix('-'))
        else {
            return false;
        };
        let number = number
            .strip_suffix("-ONLY")
            .or_else(|| number.strip_suffix("-OR-LATER"))
            .unwrap_or(number);
        number
            .split('.')
            .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            && heading_matches(suffix, number)
    }
}

// Only a bare title is version-neutral. Unknown suffixes or conflicting
// version text must never justify removing a notice.
fn heading_matches(suffix: &str, number: &str) -> bool {
    if suffix.is_empty() {
        return true;
    }
    let mut text = suffix
        .strip_prefix([',', '-', '–', '—'])
        .unwrap_or(suffix)
        .trim_start();
    if let Some(inner) = text.strip_prefix('(') {
        let Some(inner) = inner.strip_suffix(')') else {
            return false;
        };
        text = inner.trim();
    }
    let Some(version) = text.strip_prefix("VERSION ") else {
        return false;
    };
    // GNU headings can end in a publication date, e.g. June 1991 or 29 June 2007.
    let version = if let Some((v, date)) = version.split_once(',') {
        let parts = date.split_whitespace().collect::<Vec<_>>();
        let numeric = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
        let (month, year) = match parts.as_slice() {
            [month, year] => (month, year),
            [day, month, year] if day.len() <= 2 && numeric(day) => (month, year),
            _ => return false,
        };
        let months =
            "JANUARY FEBRUARY MARCH APRIL MAY JUNE JULY AUGUST SEPTEMBER OCTOBER NOVEMBER DECEMBER";
        if year.len() != 4 || !numeric(year) || !months.split_whitespace().any(|m| m == *month) {
            return false;
        }
        v.trim_end()
    } else {
        version
    };
    version.strip_suffix(".0").unwrap_or(version) == number.strip_suffix(".0").unwrap_or(number)
}

fn declarations(text: &str) -> Vec<Declaration> {
    let mut licences = Vec::new();
    let mut lines = lines(text)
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
            licences.push(Declaration::Explicit(
                expression
                    .trim_end_matches("*/")
                    .trim_end_matches("-->")
                    .trim()
                    .to_owned(),
            ));
        }
        if !line.get(..3).is_some_and(|s| s.eq_ignore_ascii_case("GNU")) {
            continue;
        }
        // A wrapped title may have up to five words. Keep the whole
        // version line so a second version cannot be lost to truncation.
        let mut upper = normalize(line);
        let mut following = lines.clone();
        while !upper.contains("LICENSE") && upper.split_whitespace().count() < 5 {
            let Some(next) = following.next() else { break };
            upper.push(' ');
            upper.push_str(&normalize(next));
        }
        for (title, family) in [
            ("GNU GENERAL PUBLIC LICENSE", "GPL"),
            ("GNU AFFERO GENERAL PUBLIC LICENSE", "AGPL"),
            ("GNU LESSER GENERAL PUBLIC LICENSE", "LGPL"),
            ("GNU LIBRARY GENERAL PUBLIC LICENSE", "LGPL"),
        ] {
            if let Some(rest) = upper.strip_prefix(title) {
                let mut suffix = rest.trim().to_owned();
                for next in following.take(2) {
                    // A second version line makes the heading ambiguous.
                    if !matches!(
                        suffix.as_str(),
                        "" | "," | "-" | "–" | "—" | "(" | "VERSION"
                    ) && !next
                        .get(..7)
                        .is_some_and(|word| word.eq_ignore_ascii_case("version"))
                    {
                        break;
                    }
                    if !suffix.is_empty() {
                        suffix.push(' ');
                    }
                    suffix.push_str(&normalize(next));
                }
                licences.push(Declaration::Heading(family, suffix));
                break;
            }
        }
    }
    licences
}

// Give removal advice only when one complete alternative accounts for
// every declaration in the file, including any version in its heading.
fn notice_is_alternative(expression: &str, declarations: &[Declaration]) -> bool {
    let expression = normalize(&expression.replace('/', " OR "));
    expression.contains(" OR ")
        && expression.split(" OR ").any(|option| {
            declarations
                .iter()
                .all(|declaration| declaration.matches(option))
        })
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
    inherited_component: Option<(&Path, &str)>,
    members: &[&Path],
    reasons: &mut Vec<String>,
) -> std::io::Result<()> {
    // Determine the default before visiting children, independent of read_dir order.
    let manifest = MANIFESTS
        .into_iter()
        .find(|name| dir.join(name).is_file() && !dir.join(name).is_symlink());
    let default = if let Some(name) = manifest {
        decode(&fs::read(dir.join(name))?)
            .and_then(|text| manifest_licence(name, text.trim_start_matches(preamble)))
    } else {
        None
    };
    let component = if manifest.is_some() {
        Some((dir, default.as_deref().unwrap_or_default()))
    } else {
        inherited_component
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
        if let Some(name) = name.to_str()
            && MANIFESTS.contains(&name)
            && !members.contains(&path.as_path())
        {
            licences.push(Declaration::Explicit(
                manifest_licence(name, text).unwrap_or_default(),
            ));
        }
        licences.extend(declarations(text));
        if role != "source" && licences.is_empty() && !notice_document(&path) {
            licences.push(Declaration::Explicit(
                component.map_or("", |(_, licence)| licence).to_owned(),
            ));
        }
        let root = component.map_or(dir, |(root, _)| root);
        let notice = notice_document(&path);
        let mut errors = Vec::new();
        for declaration in &licences {
            let l = declaration.id();
            if let Err(e) = component_policy(role, l, |id| notice || matching_notice(dir, root, id))
            {
                errors.push(format!("({l}): {e}"));
            }
        }
        if !errors.is_empty() {
            let mut reason = format!("{} {}", path.display(), errors.join(", "));
            if notice {
                if let Some((_, expression)) = component
                    && notice_is_alternative(expression, &licences)
                {
                    reason.push_str(&format!(
                        " (component {expression}): remove the unused alternative's licence text"
                    ));
                } else {
                    reason.push_str(": licence notice not allowed in this component: review it");
                }
            }
            reasons.push(reason);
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

#[test]
fn notice_line_boundaries() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target")
        .join(format!("separators-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let mut missed = vec![];
    for sep in [
        "\n", "\r", "\r\n", "\u{85}", "\u{2028}", "\u{2029}", "\u{b}", "\u{c}",
    ] {
        for label in [
            "GNU GENERAL PUBLIC LICENSE",
            "GNU AFFERO GENERAL PUBLIC LICENSE",
            "GNU LESSER GENERAL PUBLIC LICENSE",
            "GNU LIBRARY GENERAL PUBLIC LICENSE",
            "// SPDX-License-Identifier: GPL-3.0-only",
        ] {
            let text = format!("\u{feff}Copyright 2026{sep}{label}{sep}Version 3");
            for (enc, bytes) in [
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
                fs::write(root.join("NOTICE"), bytes).unwrap();
                let mut errors = vec![];
                scan(&root, "source", &[], &mut errors).unwrap();
                if !errors.iter().any(|e| e.contains("share-alike")) {
                    missed.push((sep, label, enc));
                }
            }
        }
    }
    fs::remove_dir_all(root).unwrap();
    assert!(missed.is_empty(), "{missed:?}");
}

#[test]
fn inherited_component_licence() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target")
        .join(format!("inherit-{}", std::process::id()));
    let mut failures = vec![];
    for (name, text) in [
        ("Cargo.toml", "[package]\nlicense='MIT'"),
        ("package.json", r#"{"license":"MIT"}"#),
        ("pyproject.toml", "[project]\nlicense='MIT'"),
    ] {
        let dir = root.join("vendor/p");
        fs::create_dir_all(dir.join("src/nested")).unwrap();
        fs::write(dir.join(name), text).unwrap();
        fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../LICENSE-MIT"),
            dir.join("LICENSE"),
        )
        .unwrap();
        fs::write(dir.join("src/nested/lib.rs"), "pub fn item(){}").unwrap();
        let mut errors = vec![];
        scan(&root, "source", &[], &mut errors).unwrap();
        failures.extend(errors);
        fs::remove_dir_all(&root).unwrap();
    }
    assert!(failures.is_empty(), "{failures:?}");
}

#[test]
fn mixed_notice_scope() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target")
        .join(format!("mixed-{}", std::process::id()));
    let dir = root.join("vendor/p");
    fs::create_dir_all(dir.join("src/nested")).unwrap();
    fs::write(dir.join("Cargo.toml"), "[package]\nlicense='MIT'").unwrap();
    fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../LICENSE-MIT"),
        dir.join("LICENSE"),
    )
    .unwrap();
    let file = dir.join("src/nested/lib.rs");
    fs::write(&file, "// SPDX-License-Identifier: BSD-2-Clause").unwrap();
    let check = || {
        let mut errors = vec![];
        scan(&root, "source", &[], &mut errors).unwrap();
        errors
    };
    let mut results = vec![
        check()
            .iter()
            .any(|e| e.contains("missing notice for BSD-2-Clause")),
    ];
    for folder in ["", "src", "src/nested"] {
        let notice = dir.join(folder).join("LICENSE-BSD-2-Clause");
        fs::write(
            &notice,
            "BSD 2-Clause License\nRedistribution and use in source and binary forms",
        )
        .unwrap();
        results.push(check().is_empty());
        fs::remove_file(notice).unwrap();
    }
    fs::write(&file, "// SPDX-License-Identifier: GPL-3.0-only").unwrap();
    fs::write(
        dir.join("src/NOTICE"),
        "SPDX-License-Identifier: GPL-3.0-only",
    )
    .unwrap();
    results.push(
        check()
            .iter()
            .any(|e| e.contains("lib.rs") && e.contains("share-alike")),
    );
    fs::remove_dir_all(root).unwrap();
    assert!(results.iter().all(|&pass| pass), "{results:?}");
}

#[test]
fn bsd_vendor_licences() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target")
        .join(format!("bsd-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let mut errors = vec![];
    for licence in ["BSD-2-Clause", "BSD-3-Clause"] {
        fs::write(
            root.join("Cargo.toml"),
            format!("[package]\nlicense='{licence}'"),
        )
        .unwrap();
        fs::write(
            root.join("LICENSE"),
            format!("SPDX-License-Identifier: {licence}"),
        )
        .unwrap();
        fs::write(
            root.join("lib.rs"),
            format!("// SPDX-License-Identifier: {}", licence.to_lowercase()),
        )
        .unwrap();
        scan(&root, "library", &[], &mut errors).unwrap();
    }
    fs::remove_dir_all(root).unwrap();
    assert!(errors.is_empty(), "{errors:?}");
}

#[test]
fn first_notice_line() {
    for text in [
        "This component does not use the BSD 2-Clause license.",
        "MIT License\nBSD 2-Clause License",
        "MIT License\nSPDX-License-Identifier: BSD-2-Clause",
        "BSD 2-Clause License for another component",
    ] {
        assert!(!matches_notice(text, "BSD-2-Clause"), "{text}");
    }
    for text in [
        "\u{feff}  \r\n  bsd   2-Clause License\nSPDX-License-Identifier: Apache-2.0",
        "\u{2028}\tSPDX-License-Identifier: BSD-2-Clause",
    ] {
        assert!(matches_notice(text, "BSD-2-Clause"), "{text}");
    }
}

#[test]
fn component_expressions() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target")
        .join(format!("dual-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("lib.rs"), "pub fn item(){}").unwrap();
    let mut failed = Vec::new();
    for (mit, apache) in [(true, true), (true, false), (false, true), (false, false)] {
        for (present, source, dest) in [
            (mit, "LICENSE-MIT", "LICENSE-MIT"),
            (apache, "LICENSE", "LICENSE-APACHE"),
        ] {
            if present {
                fs::copy(
                    Path::new(env!("CARGO_MANIFEST_DIR"))
                        .join("../..")
                        .join(source),
                    root.join(dest),
                )
                .unwrap();
            } else if root.join(dest).exists() {
                fs::remove_file(root.join(dest)).unwrap();
            }
        }
        for (expression, ok) in [
            ("MIT OR Apache-2.0", mit || apache),
            ("Apache-2.0 OR MIT", mit || apache),
            ("MIT/Apache-2.0", mit || apache),
            ("MIT AND Apache-2.0", mit && apache),
            ("MIT OR GPL-3.0-only", mit),
            ("MIT AND GPL-3.0-only", false),
            ("MIT XOR Apache-2.0", false),
            ("MIT WITH LLVM-exception", false),
        ] {
            fs::write(
                root.join("Cargo.toml"),
                format!("[package]\nlicense='{expression}'"),
            )
            .unwrap();
            let mut errors = Vec::new();
            scan(&root, "library", &[], &mut errors).unwrap();
            if errors.is_empty() != ok
                || (expression.contains("XOR") || expression.contains("WITH"))
                    && !errors.iter().any(|e| e.contains("unsupported"))
            {
                failed.push((expression, mit, apache));
            }
        }
    }
    fs::remove_dir_all(root).unwrap();
    assert!(failed.is_empty(), "{failed:?}");
    assert!(
        policy(
            "library",
            "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT",
            true
        )
        .is_ok()
    );
}

#[test]
fn unused_alternative_notice() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target")
        .join(format!("unused-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let expression = "MIT OR GPL-3.0-only";
    fs::write(
        root.join("Cargo.toml"),
        format!("[package]\nlicense='{expression}'"),
    )
    .unwrap();
    fs::write(root.join("LICENSE-MIT"), "MIT License").unwrap();
    fs::write(root.join("lib.rs"), "pub fn item(){}").unwrap();
    let mut errors = Vec::new();
    scan(&root, "library", &[], &mut errors).unwrap();
    assert!(errors.is_empty(), "{errors:?}");
    for text in [
        "SPDX-License-Identifier: GPL-3.0-only",
        "GNU GENERAL PUBLIC LICENSE",
    ] {
        fs::write(root.join("LICENSE-GPL"), text).unwrap();
        errors.clear();
        scan(&root, "library", &[], &mut errors).unwrap();
        assert!(
            errors.iter().any(|error| error.contains("LICENSE-GPL")
                && error.contains(expression)
                && error.contains("remove the unused alternative's licence text")),
            "{errors:?}"
        );
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn unrelated_notice() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target")
        .join(format!("unrelated-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("LICENSE-MIT"), "MIT License").unwrap();
    fs::write(root.join("lib.rs"), "pub fn item(){}").unwrap();
    for (expression, notice) in [
        ("MIT OR Apache-2.0", "GNU GENERAL PUBLIC LICENSE"),
        ("MIT OR Apache-2.0", "SPDX-License-Identifier: GPL-3.0-only"),
        ("MIT OR GPL-3.0-only", "GNU AFFERO GENERAL PUBLIC LICENSE"),
        (
            "MIT OR GPL-3.0-only",
            "SPDX-License-Identifier: GPL-2.0-only",
        ),
    ] {
        fs::write(
            root.join("Cargo.toml"),
            format!("[package]\nlicense='{expression}'"),
        )
        .unwrap();
        fs::write(root.join("LICENSE-GPL"), notice).unwrap();
        let mut errors = Vec::new();
        scan(&root, "library", &[], &mut errors).unwrap();
        assert!(
            errors.iter().any(|e| e.contains("LICENSE-GPL")
                && e.contains("licence notice not allowed in this component: review it")),
            "{errors:?}"
        );
        assert!(
            !errors.iter().any(|e| e.contains("remove the unused")),
            "{errors:?}"
        );
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn notice_advice_by_version_and_alternative() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target")
        .join(format!("notice-version-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("LICENSE-MIT"), "MIT License").unwrap();
    let gpl2 = "GNU GENERAL PUBLIC LICENSE\nVersion 2, June 1991";
    let gpl3 = "GNU GENERAL PUBLIC LICENSE\nVersion 3, 29 June 2007";
    let id = "SPDX-License-Identifier: GPL-3.0-only";
    let comma = "GNU GENERAL PUBLIC LICENSE, Version 2, June 1991";
    let dash = "GNU GENERAL PUBLIC LICENSE - Version 2, June 1991";
    let paren = "GNU GENERAL PUBLIC LICENSE (Version 2, June 1991)";
    let mut failed = Vec::new();
    for (expr, notice, remove) in [
        ("MIT OR GPL-3.0-only", comma, false),
        ("MIT OR GPL-3.0-only", dash, false),
        ("MIT OR GPL-3.0-only", paren, false),
        ("MIT OR GPL-2.0-only", comma, true),
        ("MIT OR GPL-2.0-only", dash, true),
        ("MIT OR GPL-2.0-only", paren, true),
        (
            "MIT OR GPL-2.0-only",
            "GNU GENERAL PUBLIC LICENSE (Version 2)",
            true,
        ),
        (
            "MIT OR LGPL-2.1-only",
            "GNU LESSER GENERAL PUBLIC LICENSE — Version 2.1, February 1999",
            true,
        ),
        (
            "MIT OR GPL-3.0-only",
            "GNU GENERAL PUBLIC LICENSE (Version unknown)",
            false,
        ),
        (
            "MIT OR GPL-3.0-only",
            "GNU GENERAL PUBLIC LICENSE Version 3 or 2",
            false,
        ),
        (
            "MIT OR GPL-3.0-only",
            "GNU GENERAL PUBLIC LICENSE: v2",
            false,
        ),
        (
            "MIT OR GPL-3.0-only",
            "GNU GENERAL PUBLIC LICENSE\nVersion 3\nVersion 2",
            false,
        ),
        (
            "MIT OR GPL-3.0-only",
            "GNU GENERAL PUBLIC LICENSE Version 3, Version 2002",
            false,
        ),
        ("MIT OR GPL-3.0-only", gpl2, false),
        ("MIT OR GPL-2.0-only", gpl2, true),
        (
            "MIT OR GPL-2.0-only OR GPL-3.0-only",
            "SPDX-License-Identifier: GPL-3.0-only\nGNU GENERAL PUBLIC LICENSE\nVersion 2, June 1991",
            false,
        ),
        (
            "MIT OR LGPL-2.1-or-later",
            "GNU LESSER GENERAL PUBLIC LICENSE\nVersion 2.1, February 1999",
            true,
        ),
        (
            "MIT OR GPL-3.0-only",
            "SPDX-License-Identifier: GPL-2.0-only\nGNU GENERAL PUBLIC LICENSE\nVersion 2, June 1991",
            false,
        ),
        (
            "MIT OR GPL-3.0-only",
            "SPDX-License-Identifier: GPL-3.0-only\nGNU GENERAL PUBLIC LICENSE\nVersion 2, June 1991",
            false,
        ),
        ("MIT OR GPL-3.0-only", gpl3, true),
        (
            "MIT OR GPL-3.0-only",
            "SPDX-License-Identifier: GPL-3.0-only\nGNU GENERAL PUBLIC LICENSE\nVersion 3, 29 June 2007",
            true,
        ),
        ("MIT / GPL-3.0-only", id, true),
        ("MIT/GPL-3.0-only", id, true),
        (
            "MIT   OR   GPL-3.0-only   AND   MPL-2.0",
            "GNU GENERAL PUBLIC LICENSE",
            false,
        ),
        ("MIT OR GPL-3.0-only AND MPL-2.0", id, false),
    ] {
        fs::write(
            root.join("Cargo.toml"),
            format!("[package]\nlicense='{expr}'"),
        )
        .unwrap();
        fs::write(root.join("LICENSE-GPL"), notice).unwrap();
        let mut errors = Vec::new();
        scan(&root, "library", &[], &mut errors).unwrap();
        let advice = errors.join("\n");
        if advice.matches("remove the unused").count() != usize::from(remove)
            || advice.matches("review it").count() != usize::from(!remove)
        {
            failed.push((expr, notice, advice));
        }
    }
    fs::remove_dir_all(root).unwrap();
    assert!(failed.is_empty(), "{failed:?}");
}
