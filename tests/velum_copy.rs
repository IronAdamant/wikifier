//! Verifies that the embedded Velum v0.3.4 core subset under `src/velum/` matches the
//! pinned verbatim hashes from Velum's `conformance/core-stamps.txt` with no extra or
//! drifted files.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use wikifier::velum::crypto::sha256_hex;

const EXPECTED_FILES: &[(&str, &str)] = &[
    (
        "compact.rs",
        "f921bdfe8708f3e95f95b5a8bdba7826728ecf39a0a60de7ac1661aedf40e82e",
    ),
    (
        "crypto.rs",
        "2a776531d786a0f01cc657cc6020f3a1a9c5aa1c97a8e419c0086e1bf50cebfd",
    ),
    (
        "health.rs",
        "77e2f54b859266d7f2dec6a0576b89588ba65de3236a8052f1c736e8336158cf",
    ),
    (
        "json.rs",
        "4e130db194726393f9d8ff383b94ba596b7052b6535a1e75c4088bc22fd7c0be",
    ),
    (
        "json_parse.rs",
        "c514d82dc0007cb31761d68683a041f3c139bb2e2612b581a46e8d6a56d3e989",
    ),
    (
        "root.rs",
        "68f079699ed93cf8ae4d88c301e2e746e990a2aaf5822d8ab472df74dfcb7005",
    ),
];

fn normalize_crlf(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\r' && i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
            i += 1;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

#[test]
fn velum_subset_matches_pinned_hashes() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/velum");
    let mut pinned = BTreeSet::new();
    for &(name, expected) in EXPECTED_FILES {
        pinned.insert(name.to_string());
        let raw = fs::read(dir.join(name)).unwrap_or_else(|e| panic!("read {name}: {e}"));
        let actual = sha256_hex(&normalize_crlf(&raw));
        assert_eq!(
            actual, expected,
            "src/velum/{name} drifted from pinned Velum v0.3.4 release"
        );
    }

    let mut present = BTreeSet::new();
    for entry in fs::read_dir(&dir).expect("read src/velum") {
        let entry = entry.expect("dir entry");
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with(".rs") && name != "mod.rs" {
            present.insert(name);
        }
    }
    assert_eq!(
        present, pinned,
        "src/velum/*.rs files must exactly match pinned Velum v0.3.4 subset"
    );
}
