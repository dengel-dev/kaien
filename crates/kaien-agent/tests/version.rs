#[test]
fn version_needs_no_runtime_config_and_creates_no_key() {
    let dir = std::env::temp_dir().join(format!("kaien-version-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let key = dir.join("receipt.key");
    let result = std::process::Command::new(env!("CARGO_BIN_EXE_kaien-agent"))
        .env_clear()
        .env("AGENT_RECEIPT_KEY", &key)
        .arg("--version")
        .output()
        .unwrap();
    let wrote_key = key.exists();
    std::fs::remove_dir_all(dir).unwrap();
    assert!(!wrote_key);
    assert!(result.status.success());
    assert_eq!(
        result.stdout,
        concat!("kaien-agent ", env!("CARGO_PKG_VERSION"), "\n").as_bytes()
    );
}
