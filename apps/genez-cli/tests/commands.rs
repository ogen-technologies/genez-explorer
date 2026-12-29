use std::process::Command;

const CLI: &str = env!("CARGO_BIN_EXE_genez-inspect");

#[test]
fn version_and_protocol_need_no_profile() {
    let output = Command::new(CLI).arg("--version").output().unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8(output.stdout)
        .unwrap()
        .starts_with(concat!("genez-inspect ", env!("CARGO_PKG_VERSION"), " ")));
    let output = Command::new(CLI).arg("--worker-contract").output().unwrap();
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().trim(),
        genez_infrastructure::worker_launcher::build_contract()
    );
}

#[test]
fn license_matches_the_distributed_text_without_opening_a_profile() {
    let result = Command::new(CLI)
        .env_clear()
        .arg("--license")
        .output()
        .unwrap();
    assert!(result.status.success());
    let notice = String::from_utf8(result.stdout).unwrap();
    assert!(notice.lines().next().unwrap().ends_with("GPL-3.0-only"));
    assert!(notice.ends_with(include_str!("../../../LICENSE")));
}

#[test]
fn malformed_commands_fail_before_navigation_or_file_creation() {
    for args in [
        &["--unrecognized"][..],
        &["--protection", "balanced"],
        &["--servo", "--protection", "missing"],
        &[
            "--servo",
            "--protection",
            "filtered",
            "--protection",
            "standard",
        ],
        &["--render-svg", "--demo"],
        &["--render-png", "--servo"],
        &["--demo", "--extra"],
        &["--render-svg", "discard.svg", "--demo", "extra"],
    ] {
        let result = Command::new(CLI).args(args).output().unwrap();
        assert!(!result.status.success(), "{args:?}");
        assert!(result.stdout.is_empty());
    }
}
