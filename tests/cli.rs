use std::process::Command;

#[test]
fn batch_dry_run_prints_one_url_per_line() {
    let output = Command::new(env!("CARGO_BIN_EXE_drift"))
        .args([
            "batch",
            " https://example.test/[a-b]/file*.zip\n",
            "--dry-run",
            "--from",
            "8",
            "--to",
            "9",
            "--padding",
            "3",
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{:?}", output.stderr);
    assert_eq!(
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        [
            "https://example.test/a/file008.zip",
            "https://example.test/a/file009.zip",
            "https://example.test/b/file008.zip",
            "https://example.test/b/file009.zip",
        ],
    );
}

#[test]
fn batch_dry_run_rejects_an_unsupported_url_before_printing() {
    let output = Command::new(env!("CARGO_BIN_EXE_drift"))
        .args(["batch", "file:///example/[1-2]", "--dry-run"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
}
