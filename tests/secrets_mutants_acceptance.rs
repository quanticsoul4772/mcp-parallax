//! Acceptance: the secret-name rules pin down what mutation testing found
//! unpinned. Each test fails for at least one change to
//! `src/grounded/secrets.rs` that every earlier test let through.

use mcp_parallax::grounded::secrets::{refusal, refused_folder, simplify, Platform};

fn windows_parts(path: &str) -> Vec<String> {
    simplify(path, Platform::Windows).parts
}

fn refused_on_windows(path: &str) -> bool {
    refusal(&simplify(path, Platform::Windows), Platform::Windows).is_some()
}

fn folder(parts: &[&str]) -> Option<String> {
    refused_folder(&parts.iter().map(ToString::to_string).collect::<Vec<_>>())
}

#[test]
fn a_windows_path_that_starts_with_one_separator_loses_nothing() {
    for path in [r"\.env", "/.env", r"\.ssh\known_hosts", "/.ssh/known_hosts"] {
        assert!(refused_on_windows(path), "{path} must be refused");
    }
    assert_eq!(windows_parts(r"\dir\x.txt"), ["dir", "x.txt"]);
    assert_eq!(windows_parts("/dir/x.txt"), ["dir", "x.txt"]);
}

#[test]
fn a_share_path_keeps_the_name_of_its_host() {
    assert_eq!(
        windows_parts(r"\\host\share\x.txt"),
        ["host", "share", "x.txt"]
    );
    assert_eq!(
        windows_parts("//host/share/x.txt"),
        ["host", "share", "x.txt"]
    );
}

#[test]
fn only_the_unc_form_drops_eight_characters() {
    assert_eq!(windows_parts(r"\\.\COM\x.txt"), ["COM", "x.txt"]);
    assert_eq!(windows_parts(r"\\?\vol\x.txt"), ["vol", "x.txt"]);
}

#[test]
fn a_short_or_odd_windows_path_is_left_as_it_is() {
    for path in ["a", "ab"] {
        assert_eq!(windows_parts(path), [path]);
    }
    assert_eq!(windows_parts("ab?/x.txt"), ["ab?", "x.txt"]);
}

#[test]
fn the_config_folder_rule_needs_both_folders() {
    assert_eq!(folder(&[".config", "gh"]), Some(".config/gh".to_string()));
    assert_eq!(
        folder(&[".config", "gcloud"]),
        Some(".config/gcloud".to_string())
    );
    for parts in [
        &["gh"][..],
        &["work", "gh"],
        &["work", "gcloud"],
        &[".config", "nvim"],
    ] {
        assert_eq!(folder(parts), None, "{parts:?}");
    }
}
