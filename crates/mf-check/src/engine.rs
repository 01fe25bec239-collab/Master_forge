//! Sole connection to the frozen evaluator. The production API never takes
//! a registry, a decoded candidate, a cached plan or a caller's verdict.
use forge_decision::{Checks, Document, Plan, Registry, gate};

pub(super) fn discrete(
    check: Checks,
    declaration: &[u8],
    reference: &[u8],
    candidate: &[u8],
    records: &[&[u8]],
    key: &gate::Key,
    output: &str,
    witness: &str,
) -> gate::Receipt {
    let plan = Plan::new(check, records, Registry::Production);
    let r = Document::new(reference);
    let evaluated = plan
        .bind(&Document::new(declaration), &r)
        .evaluate(&Document::new(candidate));
    evaluated
        .receipts(key, output, |_| witness.into())
        .pop()
        .expect("one discrete check")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_bytes_keep_the_original_precedence() {
        let key = gate::Key {
            pi: "v1".into(),
            s: "m".into(),
            w: "w".into(),
        };
        let r = discrete(
            Checks::Tokens,
            b"x",
            &[],
            b"bad",
            &[b""],
            &key,
            "y",
            "input",
        );
        assert_eq!(r.status, "Inconclusive");
        assert_eq!(r.reason, "InvalidPolicy(declaration)");
        assert_eq!(r.scope, "none");
        assert_eq!(r.record.unwrap().1.len(), 1);
    }
}
