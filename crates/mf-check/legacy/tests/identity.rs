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
        // Since the workspace also locks another syn, the lock file writes this
        // same dependency with its version. Any other version still fails here.
        let entry = entry.replace("\"syn 3.0.10\"", "\"syn\"");
        hash.update(entry.as_bytes());
        hash.update(b"\n");
    }
    assert_eq!(
        hex::encode(hash.finalize()),
        "17641dd95dbe8ce988716b2d260055b629d4e45e228747461c88a9702be18421"
    );
}

#[test]
fn frozen_library_bytes() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let files = [
        (
            "continuous.rs",
            "ec0f0f55f2f47100136a5215e81944554677eadb5bc945ae6c75eafa23f5bf9f",
        ),
        (
            "gate.rs",
            "ff1680ae369580da8aeb848f17848375e569db0aad2fc338bf7afd342d81ed0b",
        ),
        (
            "lib.rs",
            "8bca96357520ac440f8cc31d6aac1c79d2a2b479ae0947abb88bdf6bb66adf29",
        ),
        (
            "policy.rs",
            "9a646d1ad0f843d5192bbebdf353dac319f103b05a70f3ba0cc8a3f7d1102489",
        ),
        (
            "sampled.rs",
            "da8f1c4b40260bfa3256d721c6c9789d9aa6c5e0534eb21bce5b96292cdcfdae",
        ),
        (
            "select.rs",
            "3ce5bbccd6785c0f3034f8f4c0530865ccee169ac2c9c74ec78139e07f802493",
        ),
        (
            "wire.rs",
            "4f5f04485d6cb65418be63337caa2192057135d559b4c91e1f6e77676d248d85",
        ),
    ];
    for (name, expected) in files {
        let bytes = std::fs::read(root.join(name)).unwrap();
        assert_eq!(hex::encode(Sha256::digest(bytes)), expected, "{name}");
    }
}
