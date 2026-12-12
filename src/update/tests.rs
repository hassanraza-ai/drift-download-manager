use super::*;
use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use serde_json::{Value, json};

const NOW: u64 = 1_800_000_000;

fn document() -> Value {
    json!({
        "schema": 1,
        "channel": "stable",
        "version": "1.2.3",
        "issued_at": NOW - 60,
        "expires_at": NOW + 3600,
        "notes": "https://downloads.example.test/release",
        "artifacts": [{
            "platform": "windows",
            "architecture": "x86_64",
            "url": "https://downloads.example.test/drift.msi",
            "bytes": 3,
            "sha256": "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        }]
    })
}

fn sign(document: &Value, key: &Ed25519KeyPair) -> Vec<u8> {
    let data = serde_json::to_vec(document).unwrap();
    serde_json::to_vec(&json!({
        "manifest": STANDARD.encode(&data),
        "signature": STANDARD.encode(key.sign(&data)),
    }))
    .unwrap()
}

#[test]
fn signed_updates_require_authentic_fresh_metadata_and_match_installed_version() {
    let key = Ed25519KeyPair::from_seed_unchecked(&[11; 32]).unwrap();
    let public = key.public_key().as_ref();
    let signed = sign(&document(), &key);
    let manifest = verify_manifest(&signed, public, "stable", NOW).unwrap();
    let current = Version::new(1, 2, 2);
    assert!(
        select_artifact(&manifest, &current, "windows", "x86_64")
            .unwrap()
            .is_some()
    );
    assert!(
        select_artifact(&manifest, &current, "linux", "x86_64")
            .unwrap()
            .is_none()
    );
    let installed = Version::parse("1.2.3+packaging").unwrap();
    assert!(
        select_artifact(&manifest, &installed, "windows", "x86_64")
            .unwrap()
            .is_none()
    );
    assert!(verify_manifest(&signed, &[42; 32], "stable", NOW).is_err());
    assert!(verify_manifest(&signed, public, "beta", NOW).is_err());
    assert!(verify_manifest(&signed, public, "stable", NOW + 3601).is_err());

    let mut envelope: Value = serde_json::from_slice(&signed).unwrap();
    let mut altered = document();
    altered["version"] = json!("1.9.0");
    envelope["manifest"] = json!(STANDARD.encode(altered.to_string()));
    assert!(verify_manifest(envelope.to_string().as_bytes(), public, "stable", NOW).is_err());

    altered["artifacts"][0]["url"] = json!("http://downloads.example.test/drift.msi");
    assert!(verify_manifest(&sign(&altered, &key), public, "stable", NOW).is_err());
}

#[test]
fn signed_package_hash_rejects_substituted_bytes() {
    let key = Ed25519KeyPair::from_seed_unchecked(&[11; 32]).unwrap();
    let manifest = verify_manifest(
        &sign(&document(), &key),
        key.public_key().as_ref(),
        "stable",
        NOW,
    )
    .unwrap();
    let package = std::env::temp_dir().join(format!("drift-package-{}", uuid::Uuid::new_v4()));
    let mut file = File::create_new(&package).unwrap();
    use io::Write as _;
    file.write_all(b"abc").unwrap();
    drop(file);
    assert!(verify_file(&package, &manifest.artifacts[0]).is_ok());
    std::fs::write(&package, b"xyz").unwrap();
    let result = verify_file(&package, &manifest.artifacts[0]);
    std::fs::remove_file(package).unwrap();
    assert!(result.is_err());
}
