//! Generated SDK programs can be read back without running user code.
use super::*;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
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
    /// Compare the ordered roots received by `answer`. A missing or partial
    /// root asks for a whole-design recheck, even for two identical drafts.
    pub fn diff(&self, other: &Self) -> Delta {
        Delta {
            semantic: self.error.is_some()
                || other.error.is_some()
                || self.ordered_root.is_none()
                || self.ordered_root != other.ordered_root,
            editorial: self.annotations() != other.annotations(),
            floors: Vec::new(),
        }
    }

    /// Labels by occurrence in the current design. As in submission, scratch
    /// nodes have no position. Their labels remain in regenerated source and
    /// reappear here if a later edit makes those nodes reachable.
    pub fn annotations(&self) -> std::collections::BTreeMap<Position, &Annotation> {
        let mut labels = std::collections::BTreeMap::new();
        if !self.source_labels.is_empty() {
            occurrence::visit(&self.proposal, |port, position| {
                if let Some(label) = self.source_labels.get(&port.0) {
                    labels.insert(position, label);
                }
            });
        }
        labels
    }
}
#[derive(Debug, PartialEq, Eq)]
pub struct Delta {
    /// The ordered roots differ or at least one revision needs checking.
    pub semantic: bool,
    /// The labels at reachable occurrence positions differ.
    pub editorial: bool,
    /// Reserved for compatibility. air-se/2 cannot attribute individual floor changes.
    pub floors: Vec<(Ty, Option<i32>, Option<i32>)>,
}
