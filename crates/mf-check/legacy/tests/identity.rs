use sha2::{Digest, Sha256};

// Pin only the packages used by this evaluator. The workspace lock also
// contains another cpufeatures version, so sha2 names its version explicitly.
#[test]
fn locked_packages() {
    let lock = include_str!("../../../../Cargo.lock");
    let packages = [
        ("autocfg", "1.5.1"),
        ("block-buffer", "0.10.4"),
        ("cfg-if", "1.0.5"),
        ("cpufeatures", "0.2.17"),
        ("crypto-common", "0.1.7"),
        ("digest", "0.10.7"),
        ("forge-decision", "0.1.0"),
        ("generic-array", "0.14.7"),
        ("hex", "0.4.3"),
        ("itoa", "1.0.19"),
        ("libc", "0.2.191"),
        ("memchr", "2.8.4"),
        ("num-bigint", "0.4.8"),
        ("num-integer", "0.1.47"),
        ("num-rational", "0.4.2"),
        ("num-traits", "0.2.19"),
        ("proc-macro2", "1.0.107"),
        ("quote", "1.0.47"),
        ("serde", "1.0.230"),
        ("serde_core", "1.0.230"),
        ("serde_derive", "1.0.230"),
        ("serde_json", "1.0.157"),
        ("sha2", "0.10.9"),
        ("syn", "3.0.10"),
        ("typenum", "1.20.1"),
        ("unicode-ident", "1.0.27"),
        ("version_check", "0.9.5"),
        ("zmij", "1.0.23"),
    ];
    let mut hash = Sha256::new();
    for (name, version) in packages {
        let prefix = format!("name = \"{name}\"\nversion = \"{version}\"\n");
        let entry = lock
            .split("[[package]]")
            .map(str::trim)
            .find(|entry| entry.starts_with(&prefix))
            .unwrap_or_else(|| panic!("missing {name} {version}"));
        hash.update(entry.as_bytes());
        hash.update(b"\n");
    }
    assert_eq!(
        hex::encode(hash.finalize()),
        "17641dd95dbe8ce988716b2d260055b629d4e45e228747461c88a9702be18421"
    );
}
