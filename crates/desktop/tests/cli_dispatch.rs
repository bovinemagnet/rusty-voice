//! Compiled-binary CLI dispatch tests for `--egui`, `--gpui`, `--help`, and
//! conflicting or unsupported flags.

use std::process::Command;

#[test]
fn help_flag_documents_egui_and_gpui_modes_and_exits_zero() {
    let bin = env!("CARGO_BIN_EXE_rusty-voice");
    let out = Command::new(bin)
        .arg("--help")
        .output()
        .expect("execute rusty-voice --help");
    assert!(out.status.success(), "expected exit 0 for --help");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("--egui"), "help missing --egui: {stdout}");
    assert!(stdout.contains("--gpui"), "help missing --gpui: {stdout}");
}

#[test]
fn conflicting_egui_and_gpui_flags_exit_with_code_2() {
    let bin = env!("CARGO_BIN_EXE_rusty-voice");
    let out = Command::new(bin)
        .args(["--egui", "--gpui"])
        .output()
        .expect("execute rusty-voice --egui --gpui");
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("Cannot specify both --egui and --gpui"),
        "unexpected stderr: {stderr}"
    );
}

#[cfg(not(feature = "gpui"))]
#[test]
fn gpui_flag_without_gpui_feature_fails_fast_with_clear_message() {
    let bin = env!("CARGO_BIN_EXE_rusty-voice");
    let out = Command::new(bin)
        .arg("--gpui")
        .output()
        .expect("execute rusty-voice --gpui");
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("--features gpui"),
        "expected feature hint in stderr: {stderr}"
    );
}
