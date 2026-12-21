//! Generated SDK programs can be read back without running user code.
use super::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Annotation {
    pub name: String,
    pub comment: String,
    pub layout: String,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    Rust,
    Python,
    Torch,
    Jax,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceArtifact {
    pub language: Lang,
    pub text: String,
}
struct Format {
    head: &'static str,
    line: &'static str,
    end: &'static str,
    tail: &'static str,
}
fn format(lang: Lang) -> Result<Format, &'static str> {
    match lang {
        Lang::Rust => Ok(Format {
            head: "use mf_sdk::air::sdk::Builder;\npub fn design() -> Result<Builder, &'static str> {\n    let mut b = Builder::default();\n",
            line: "    b.apply_json(",
            end: ")?;",
            tail: "    Ok(b)\n}\n",
        }),
        Lang::Python => Ok(Format {
            head: "from mf_sdk import Builder\ndef design():\n    b = Builder()\n",
            line: "    b.apply_json(",
            end: ")",
            tail: "    return b\n",
        }),
        _ => Err("Unsupported"),
    }
}
pub fn regenerate(root: &Builder, language: Lang) -> Result<SourceArtifact, &'static str> {
    let f = format(language)?;
    if root.withdrawn || root.error.is_some() {
        return Err("use an active draft");
    }
    let mut text = String::from(f.head);
    for call in &root.calls {
        text.push_str(f.line);
        // Quote twice: once for the command, once for the host language.
        text.push_str(&Value::String(call.to_string()).to_string());
        text.push_str(f.end);
        text.push('\n');
        if text.len() > MAX_BYTES {
            return Err("source too large");
        }
    }
    text.push_str(f.tail);
    if text.len() > MAX_BYTES {
        return Err("source too large");
    }
    Ok(SourceArtifact { language, text })
}
impl SourceArtifact {
    pub fn reopen(&self) -> Result<Builder, &'static str> {
        let f = format(self.language)?;
        let bad = "expected generated SDK source";
        if self.text.len() > MAX_BYTES {
            return Err("source too large");
        }
        let body = self
            .text
            .strip_prefix(f.head)
            .and_then(|s| s.strip_suffix(f.tail))
            .ok_or(bad)?;
        let mut b = Builder::default();
        for line in body.lines() {
            let quoted = line
                .strip_prefix(f.line)
                .and_then(|s| s.strip_suffix(f.end))
                .ok_or(bad)?;
            let command: String = serde_json::from_str(quoted).map_err(|_| bad)?;
            b.apply_json(&command)?;
        }
        Ok(b)
    }
}
impl Builder {
    pub fn annotations(&self) -> &std::collections::BTreeMap<u32, Annotation> {
        &self.annotations
    }
    pub fn diff(&self, other: &Self) -> Delta {
        let live = |b: &Builder| {
            let mut p = b.proposal.clone();
            let reachable::LiveIds { nodes, types } =
                reachable::compact(&mut p, reachable::Order::Comparison).ok()?;
            let annotations = b
                .annotations
                .iter()
                .filter_map(|(&i, a)| Some((nodes[i as usize]?, a.clone())))
                .collect::<std::collections::BTreeMap<_, _>>();
            Some((p, annotations, types))
        };
        let (Some((a, labels, ids)), Some((b, other_labels, _))) = (live(self), live(other)) else {
            return Delta {
                semantic: self.proposal != other.proposal,
                editorial: self.annotations != other.annotations,
                floors: vec![],
            };
        };
        Delta {
            semantic: a != b,
            editorial: labels != other_labels,
            floors: ids
                .into_iter()
                .zip(a.types.iter().zip(&b.types))
                .filter_map(|(id, (a, b))| {
                    (a.floor != b.floor).then_some((Ty(id), a.floor, b.floor))
                })
                .collect(),
        }
    }
}
#[derive(Debug, PartialEq, Eq)]
pub struct Delta {
    pub semantic: bool,
    pub editorial: bool,
    pub floors: Vec<(Ty, Option<i32>, Option<i32>)>,
}
