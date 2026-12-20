//! The edge table check: resolved dependencies, module imports and the licence ban.

use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// One row of the edge table.
#[derive(Debug, Default)]
pub struct Row {
    pub name: String,
    pub members: Vec<String>,
    pub allowed: BTreeSet<String>,
    pub external: BTreeSet<String>,
    /// First-party packages that may be reached through an allowed package,
    /// but never be declared.
    pub below: BTreeSet<String>,
    /// Packages that only the tests and examples of the members may use.
    pub tests: BTreeSet<String>,
    /// The only part of one allowed package that the members may name.
    pub only: Option<(String, String)>,
    pub module: Option<(String, String)>,
}

/// The whole edge table.
#[derive(Debug, Default)]
pub struct Table {
    pub rows: Vec<Row>,
    pub refused_words: Vec<String>,
    pub build: toml::Table,
    /// Folders outside every package, with the packages that may embed their
    /// files as data.
    pub data: BTreeMap<String, Vec<String>>,
}

fn strings(v: Option<&toml::Value>, what: &str) -> Result<Vec<String>, String> {
    match v {
        None => Ok(Vec::new()),
        Some(toml::Value::Array(a)) => a
            .iter()
            .map(|x| {
                x.as_str()
                    .map(str::to_string)
                    .ok_or_else(|| format!("{what} must list text values"))
            })
            .collect(),
        Some(_) => Err(format!("{what} must be a list")),
    }
}

impl Table {
    pub fn permits(&self, key: &str, value: &str) -> bool {
        self.build
            .get(key)
            .and_then(|a| a.as_array())
            .is_some_and(|a| a.iter().any(|x| x.as_str() == Some(value)))
    }
    pub fn parse(text: &str) -> Result<Self, String> {
        let doc: toml::Table =
            toml::from_str(text).map_err(|e| format!("edges.toml is not valid: {e}"))?;
        let mut table = Table {
            build: doc
                .get("build")
                .and_then(toml::Value::as_table)
                .cloned()
                .unwrap_or_default(),
            ..Table::default()
        };
        let rows = doc
            .get("row")
            .and_then(toml::Value::as_table)
            .ok_or("edges.toml has no [row.*] tables")?;
        for (name, v) in rows {
            let t = v
                .as_table()
                .ok_or_else(|| format!("row {name} is not a table"))?;
            let what = |k: &str| format!("row {name}: {k}");
            let module = match (t.get("module"), t.get("path")) {
                (Some(m), Some(p)) => Some((
                    m.as_str().ok_or_else(|| what("module"))?.to_string(),
                    p.as_str().ok_or_else(|| what("path"))?.to_string(),
                )),
                (None, None) => None,
                _ => return Err(what("module and path go together")),
            };
            let only = match t.get("only") {
                None => None,
                Some(v) => Some(
                    v.as_str()
                        .and_then(|s| s.split_once("::"))
                        .map(|(a, b)| (a.to_string(), b.to_string()))
                        .ok_or_else(|| what("only must be package::module"))?,
                ),
            };
            table.rows.push(Row {
                name: name.clone(),
                members: strings(t.get("members"), &what("members"))?,
                allowed: strings(t.get("allowed"), &what("allowed"))?
                    .into_iter()
                    .collect(),
                external: strings(t.get("external"), &what("external"))?
                    .into_iter()
                    .collect(),
                below: strings(t.get("below"), &what("below"))?
                    .into_iter()
                    .collect(),
                tests: strings(t.get("tests"), &what("tests"))?
                    .into_iter()
                    .collect(),
                only,
                module,
            });
        }
        for (folder, packages) in doc
            .get("data")
            .and_then(toml::Value::as_table)
            .into_iter()
            .flatten()
        {
            table
                .data
                .insert(folder.clone(), strings(Some(packages), "data")?);
        }
        table.refused_words = strings(
            doc.get("licences")
                .and_then(|l| l.as_table())
                .and_then(|l| l.get("refused_words")),
            "licences.refused_words",
        )?;
        if table.refused_words.is_empty() {
            return Err("edges.toml must name refused licence words".into());
        }
        Ok(table)
    }
}

/// Checks the resolved graph of `cargo metadata --format-version 1` against the table.
pub fn check_graph(meta: &Value, table: &Table) -> Vec<String> {
    let mut reasons = Vec::new();
    let empty = Vec::new();
    let packages = meta["packages"].as_array().unwrap_or(&empty);
    let by_id: BTreeMap<&str, &Value> = packages
        .iter()
        .filter_map(|p| Some((p["id"].as_str()?, p)))
        .collect();
    let name_of = |id: &str| {
        by_id
            .get(id)
            .and_then(|p| p["name"].as_str())
            .unwrap_or(id)
            .to_string()
    };
    let member_ids: BTreeSet<&str> = meta["workspace_members"]
        .as_array()
        .unwrap_or(&empty)
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let members: BTreeSet<_> = member_ids.iter().map(|id| name_of(id)).collect();

    // Every member belongs to exactly one row, and every named member exists.
    let mut row_of: BTreeMap<&str, &Row> = BTreeMap::new();
    for row in &table.rows {
        for m in &row.members {
            if row_of.insert(m, row).is_some() {
                reasons.push(format!("package {m} is listed in more than one row"));
            }
            if !members.contains(m) {
                reasons.push(format!(
                    "row {} names package {m}, which is not in the workspace",
                    row.name
                ));
            }
        }
    }
    for m in &members {
        if !row_of.contains_key(m.as_str()) {
            reasons.push(format!(
                "package {m} has no row in edges.toml; add its row before it is built"
            ));
        }
    }

    let member_row = |id: &str| {
        if !member_ids.contains(id) {
            return None;
        }
        row_of.get(name_of(id).as_str()).copied()
    };

    // Cargo filters resolved nodes by platform, but preserves declarations for
    // inactive targets. Check both, using package identity even for aliases.
    for p in packages {
        let name = p["name"].as_str().unwrap_or_default();
        let member = member_row(p["id"].as_str().unwrap_or_default());
        for target in p["targets"].as_array().unwrap_or(&empty) {
            for kind in target["kind"].as_array().unwrap_or(&empty) {
                let group = match kind.as_str() {
                    Some("custom-build") => "scripts",
                    Some("proc-macro") => "macros",
                    _ => continue,
                };
                if member.is_some() || !table.permits(group, name) {
                    reasons.push(format!("{name} has an unreviewed {kind} target"));
                }
            }
        }
        let Some(row) = member else {
            continue;
        };
        for dep in p["dependencies"].as_array().unwrap_or(&empty) {
            let to = dep["name"].as_str().unwrap_or_default();
            let kind = dep["kind"].as_str().unwrap_or("normal");
            let alias = dep["rename"].as_str().unwrap_or(to);
            let target = dep["target"].as_str().unwrap_or("all");
            if row.only.as_ref().is_some_and(|(p, _)| p == to) && !dep["rename"].is_null() {
                reasons.push(format!("{name} must use {to} under its own name"));
            }
            let listed = row.allowed.contains(to)
                || row.external.contains(to)
                || kind == "dev" && row.tests.contains(to);
            if !listed || kind == "build" {
                reasons.push(format!(
                    "{name} declares forbidden {kind} dependency {to} as {alias} for {target}"
                ));
            }
        }
    }

    let nodes = meta["resolve"]["nodes"].as_array().unwrap_or(&empty);
    if nodes.is_empty() {
        reasons.push("cargo metadata gave no resolved graph".into());
    }
    for node in nodes {
        let id = node["id"].as_str().unwrap_or_default();
        let from = name_of(id);

        if let Some(p) = by_id.get(id) {
            let version = p["version"].as_str().unwrap_or_default();
            let key = format!("{from}@{version}");
            let allowed = table
                .build
                .get("features")
                .and_then(|v| v.get(&key))
                .and_then(|a| a.as_array());
            if !member_ids.contains(id)
                && !table.build.is_empty()
                && (allowed.is_none()
                    || p["source"] != "registry+https://github.com/rust-lang/crates.io-index")
            {
                reasons.push(format!("unreviewed package or source: {key}"));
            }
            for f in node["features"].as_array().unwrap_or(&empty) {
                if !allowed.is_some_and(|a| a.iter().any(|x| x.as_str() == f.as_str())) {
                    reasons.push(format!("{from} resolved unreviewed feature {f}"));
                }
            }
        } else {
            reasons.push(format!("missing package for {id}"));
        }
        // Licence ban over the whole locked graph.
        match by_id.get(id).and_then(|p| p["license"].as_str()) {
            None => reasons.push(format!(
                "package {from} declares no licence; it cannot be checked and is refused"
            )),
            Some(l) => {
                let upper = l.to_uppercase();
                for w in &table.refused_words {
                    if upper.contains(&w.to_uppercase()) {
                        reasons.push(format!(
                            "package {from} has the share-alike licence \"{l}\"; it is refused"
                        ));
                    }
                }
            }
        }

        let Some(row) = member_row(id) else {
            continue;
        };
        for dep in node["deps"].as_array().unwrap_or(&empty) {
            let to = name_of(dep["pkg"].as_str().unwrap_or_default());
            if from == "mf-daemon"
                && let Some(package) = dep["pkg"].as_str().and_then(|id| by_id.get(id))
                && package["targets"].as_array().is_some_and(|targets| {
                    targets.iter().any(|target| {
                        target["kind"]
                            .as_array()
                            .is_some_and(|kinds| kinds.iter().any(|kind| kind == "proc-macro"))
                    })
                })
            {
                reasons.push(format!("mf-daemon depends on proc-macro {to}"));
            }
            let kinds: Vec<String> = dep["dep_kinds"]
                .as_array()
                .unwrap_or(&empty)
                .iter()
                .map(|k| k["kind"].as_str().unwrap_or("normal").to_string())
                .collect();
            let kinds = kinds.join("+");
            if kinds == "dev" && row.tests.contains(&to) {
                continue;
            }
            if member_ids.contains(dep["pkg"].as_str().unwrap_or_default()) {
                if !row.allowed.contains(&to) {
                    reasons.push(format!(
                        "{from} depends on {to} ({kinds}); row {} of the table does not allow it",
                        row.name
                    ));
                }
            } else if !row.external.contains(&to) {
                reasons.push(format!(
                    "{from} depends on the outside crate {to} ({kinds}), which row {} does not list",
                    row.name
                ));
            }
        }
    }
    // Enforce transitive exclusions even through otherwise legal bridges.
    let by_node: BTreeMap<_, _> = nodes
        .iter()
        .filter_map(|n| Some((n["id"].as_str()?, n)))
        .collect();
    for (start, node) in &by_node {
        let owner = name_of(start);
        let Some(row) = member_row(start) else {
            continue;
        };
        let mut stack = vec![*node];
        let mut seen = BTreeSet::new();
        while let Some(next) = stack.pop() {
            for dep in next["deps"].as_array().unwrap_or(&empty) {
                let id = dep["pkg"].as_str().unwrap_or_default();
                // A test-only package has its own row and its own walk.
                let test_only = next["id"] == **start
                    && row.tests.contains(&name_of(id))
                    && dep["dep_kinds"]
                        .as_array()
                        .is_some_and(|k| !k.is_empty() && k.iter().all(|k| k["kind"] == "dev"));
                if test_only || !seen.insert(id) {
                    continue;
                }
                let name = name_of(id);
                if *start != next["id"].as_str().unwrap_or_default()
                    && member_ids.contains(id)
                    && name != owner
                    && !row.allowed.contains(&name)
                    && !row.below.contains(&name)
                    && !(name == "forge-decision" && row.allowed.contains("mf-check"))
                {
                    reasons.push(format!(
                        "{owner} reaches forbidden {name} through {}",
                        name_of(next["id"].as_str().unwrap_or_default())
                    ));
                }
                if let Some(next) = by_node.get(id) {
                    stack.push(next);
                }
            }
        }
    }
    reasons
}

type RustFiles = Result<Vec<(String, String)>, String>;

/// Checks that the source of each module row names no first-party crate or sibling
/// module outside its allowed list. Line comments are ignored.
pub fn check_modules(table: &Table, read: &dyn Fn(&str) -> RustFiles) -> Vec<String> {
    let mut reasons = Vec::new();
    let mut idents: BTreeSet<String> = table
        .rows
        .iter()
        .flat_map(|r| r.members.iter().map(|m| m.replace('-', "_")))
        .collect();
    for r in &table.rows {
        if let Some((m, _)) = &r.module {
            idents.insert(m.rsplit("::").next().unwrap_or(m).to_string());
        }
    }
    for row in &table.rows {
        let Some((module, path)) = &row.module else {
            continue;
        };
        let own = module.rsplit("::").next().unwrap_or(module);
        let allowed: BTreeSet<String> = row.allowed.iter().map(|a| a.replace('-', "_")).collect();
        let files = match read(path) {
            Ok(f) => f,
            Err(e) => {
                reasons.push(format!("module {module}: {e}"));
                continue;
            }
        };
        for (file, text) in files {
            for (n, line) in text.lines().enumerate() {
                let code = line.split("//").next().unwrap_or("");
                for word in code.split(|c: char| !(c.is_alphanumeric() || c == '_')) {
                    if idents.contains(word) && word != own && !allowed.contains(word) {
                        reasons.push(format!(
                            "{file}:{}: module {module} uses {word}; row {} does not allow it",
                            n + 1,
                            row.name
                        ));
                    }
                }
            }
        }
    }
    reasons
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const TABLE: &str = r#"
[row.a]
text = "none"
members = ["a"]
allowed = []
external = ["ok-crate"]

[row.b]
text = "a"
members = ["b"]
allowed = ["a"]
external = []

[row.r]
text = "a"
module = "b::mf_research"
path = "research"
allowed = ["a"]

[row.v]
text = "a"
module = "b::mf_verify"
path = "verify"
allowed = ["a"]

[licences]
refused_words = ["GPL"]
"#;

    fn pkg(name: &str, license: Option<&str>) -> Value {
        json!({ "id": format!("{name}-id"), "name": name, "license": license })
    }

    fn dep(name: &str, kind: Option<&str>) -> Value {
        json!({ "pkg": format!("{name}-id"), "dep_kinds": [{ "kind": kind }] })
    }

    fn meta(extra_pkgs: Vec<Value>, a_deps: Vec<Value>, b_deps: Vec<Value>) -> Value {
        let mut packages = vec![
            pkg("a", Some("MIT OR Apache-2.0")),
            pkg("b", Some("MIT OR Apache-2.0")),
            pkg("ok-crate", Some("MIT")),
        ];
        let mut nodes = vec![
            json!({ "id": "a-id", "deps": a_deps }),
            json!({ "id": "b-id", "deps": b_deps }),
            json!({ "id": "ok-crate-id", "deps": [] }),
        ];
        for p in extra_pkgs {
            nodes.push(json!({ "id": p["id"].clone(), "deps": [] }));
            packages.push(p);
        }
        json!({
            "packages": packages,
            "workspace_members": ["a-id", "b-id"],
            "resolve": { "nodes": nodes }
        })
    }

    fn table() -> Table {
        Table::parse(TABLE).unwrap()
    }

    #[test]
    fn daemon_proc_macro_dependency() {
        let mut graph = meta(vec![], vec![dep("ok-crate", None)], vec![]);
        graph["packages"][0]["name"] = json!("mf-daemon");
        graph["packages"][2]["targets"] = json!([{"kind":["proc-macro"]}]);
        let mut rules = table();
        rules
            .rows
            .iter_mut()
            .find(|r| r.name == "a")
            .unwrap()
            .members = vec!["mf-daemon".into()];
        let reasons = check_graph(&graph, &rules);
        assert!(
            reasons
                .iter()
                .any(|e| e.contains("mf-daemon") && e.contains("proc-macro")),
            "{reasons:?}"
        );
    }

    #[test]
    fn otherwise_allowed_build_is_rejected() {
        let mut m = meta(vec![], vec![dep("ok-crate", Some("build"))], vec![]);
        m["packages"][0]["dependencies"] = json!([{"name":"ok-crate","kind":"build"}]);
        let reasons = check_graph(&m, &table());
        assert_eq!(
            reasons,
            ["a declares forbidden build dependency ok-crate as ok-crate for all"]
        );
    }

    #[test]
    fn outside_namesake_is_not_a_workspace_member() {
        let mut m = meta(vec![], vec![], vec![dep("a", None)]);
        m["packages"]
            .as_array_mut()
            .unwrap()
            .push(json!({"name":"a","id":"external-id","license":"MIT"}));
        m["resolve"]["nodes"][1]["deps"][0]["pkg"] = json!("external-id");
        m["resolve"]["nodes"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"external-id","deps":[]}));
        assert!(
            check_graph(&m, &table())
                .iter()
                .any(|r| r.contains("outside crate a"))
        );
    }

    #[test]
    fn clean_graph_passes() {
        let m = meta(vec![], vec![dep("ok-crate", None)], vec![dep("a", None)]);
        assert_eq!(check_graph(&m, &table()), Vec::<String>::new());
    }

    #[test]
    fn forbidden_first_party_edge_is_named() {
        let m = meta(vec![], vec![dep("b", Some("dev"))], vec![]);
        let r = check_graph(&m, &table());
        assert_eq!(r.len(), 1, "{r:?}");
        assert!(r[0].contains("a depends on b (dev)"), "{r:?}");
    }

    #[test]
    fn a_test_only_package_stays_out_of_the_product() {
        let mut rules = table();
        rules.rows[0].tests = ["b".to_string()].into();
        let with = |kinds: Value| {
            let mut edge = dep("b", None);
            edge["dep_kinds"] = kinds;
            let mut m = meta(vec![], vec![edge], vec![]);
            m["packages"][0]["dependencies"] = json!([{"name":"b","kind":"dev"}]);
            check_graph(&m, &rules)
        };
        assert_eq!(with(json!([{"kind":"dev"}])), Vec::<String>::new());
        for kinds in [
            json!([{"kind":null}]),
            json!([{"kind":"dev"},{"kind":null}]),
        ] {
            let r = with(kinds);
            assert!(r.iter().any(|x| x.contains("a depends on b")), "{r:?}");
        }
        let mut m = meta(vec![], vec![], vec![]);
        m["packages"][0]["dependencies"] = json!([{"name":"b","kind":null}]);
        assert!(check_graph(&m, &rules)[0].contains("declares forbidden normal dependency b"));
    }

    #[test]
    fn a_package_below_another_is_never_declared() {
        // b may use a, and a uses c. Only `below` lets b reach c, and only so.
        let mut rules = table();
        rules.rows.push(Row {
            name: "c".into(),
            members: vec!["c".into()],
            ..Row::default()
        });
        rules.rows[0].allowed = ["c".to_string()].into();
        let graph = |direct: bool| {
            let mut deps = vec![dep("a", None)];
            if direct {
                deps.push(dep("c", None));
            }
            let mut m = meta(vec![pkg("c", Some("MIT"))], vec![dep("c", None)], deps);
            m["workspace_members"] = json!(["a-id", "b-id", "c-id"]);
            m
        };
        let r = check_graph(&graph(false), &rules);
        assert!(
            r.iter().any(|x| x.contains("b reaches forbidden c")),
            "{r:?}"
        );
        let b = rules.rows.iter_mut().find(|r| r.name == "b").unwrap();
        b.below = ["c".to_string()].into();
        assert_eq!(check_graph(&graph(false), &rules), Vec::<String>::new());
        let r = check_graph(&graph(true), &rules);
        assert!(r.iter().any(|x| x.contains("b depends on c")), "{r:?}");
    }

    #[test]
    fn a_partly_open_package_keeps_its_name() {
        let mut rules = table();
        let b = rules.rows.iter_mut().find(|r| r.name == "b").unwrap();
        b.only = Some(("a".into(), "inspection".into()));
        let mut m = meta(vec![], vec![], vec![dep("a", None)]);
        m["packages"][1]["dependencies"] = json!([{"name":"a","rename":null}]);
        assert_eq!(check_graph(&m, &rules), Vec::<String>::new());
        m["packages"][1]["dependencies"] = json!([{"name":"a","rename":"x"}]);
        assert!(check_graph(&m, &rules)[0].contains("under its own name"));
        let wrong = TABLE.replace("external = []", "external = []\nonly = \"a\"");
        assert!(Table::parse(&wrong).is_err());
    }

    #[test]
    fn unlisted_outside_crate_is_named_also_as_build_dependency() {
        let m = meta(
            vec![pkg("sneaky", Some("MIT"))],
            vec![],
            vec![dep("a", None), dep("sneaky", Some("build"))],
        );
        let r = check_graph(&m, &table());
        assert_eq!(r.len(), 1, "{r:?}");
        assert!(r[0].contains("outside crate sneaky (build)"), "{r:?}");
    }

    #[test]
    fn share_alike_and_missing_licences_are_refused() {
        let m = meta(
            vec![pkg("gpl", Some("LGPL-3.0-or-later")), pkg("none", None)],
            vec![],
            vec![],
        );
        let r = check_graph(&m, &table());
        assert!(
            r.iter().any(|x| x.contains("gpl has the share-alike")),
            "{r:?}"
        );
        assert!(
            r.iter().any(|x| x.contains("none declares no licence")),
            "{r:?}"
        );
    }

    #[test]
    fn member_without_row_is_refused() {
        let mut m = meta(vec![], vec![], vec![]);
        m["packages"]
            .as_array_mut()
            .unwrap()
            .push(pkg("c", Some("MIT")));
        m["workspace_members"]
            .as_array_mut()
            .unwrap()
            .push(json!("c-id"));
        let r = check_graph(&m, &table());
        assert!(
            r.iter().any(|x| x.contains("package c has no row")),
            "{r:?}"
        );
    }

    #[test]
    fn module_import_outside_its_row_is_named() {
        let read = |p: &str| -> Result<Vec<(String, String)>, String> {
            Ok(match p {
                "research" => vec![(
                    "research/x.rs".into(),
                    "use a::T;\n// b is fine in a comment\nuse crate::mf_verify::V;\n".into(),
                )],
                _ => vec![("verify/y.rs".into(), "use a::T;\n".into())],
            })
        };
        let r = check_modules(&table(), &read);
        assert_eq!(r.len(), 1, "{r:?}");
        assert!(
            r[0].contains("research/x.rs:3: module b::mf_research uses mf_verify"),
            "{r:?}"
        );
    }
}

#[cfg(test)]
mod resolved {
    use super::*;
    use serde_json::json;

    #[test]
    fn rejects_aliases_hidden_targets_scripts_and_features() {
        let table = Table::parse(include_str!("../edges.toml")).unwrap();
        let meta = json!({"workspace_members":["c","p"],
           "packages":[{"name":"mf-client","id":"c","license":"MIT",
             "dependencies":[{"name":"mf-platform","rename":"helper","target":"cfg(windows)","kind":"build"}],
             "targets":[{"kind":["custom-build"]}]},
             {"name":"mf-platform","id":"p","license":"MIT"}],
           "resolve":{"nodes":[{"id":"c","features":["sneaky"],"deps":[{"name":"alias","pkg":"p","dep_kinds":[{"kind":"build"}]}]},{"id":"p","deps":[]}]}});
        let errors = check_graph(&meta, &table).join("\n");
        for evidence in [
            "mf-client depends on mf-platform (build)",
            "helper",
            "cfg(windows)",
            "custom-build",
            "sneaky",
        ] {
            assert!(
                errors.contains(evidence),
                "{evidence} missing from {errors}"
            );
        }
    }
}
