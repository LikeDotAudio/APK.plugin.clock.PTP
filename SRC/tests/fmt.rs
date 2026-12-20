// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! The test that the crate stays rustfmt-clean.
//!
//! Why: nothing in CI or check.sh runs rustfmt. The root ci.yml checks nothing on purpose; the operator's
//! `cargo test` is the enforcement. Thus the check is here, in the suite that runs. A missing rustfmt is a failure,
//! not a skip: a check that passes when it cannot look is the same as no check.

use std::process::Command;

/// Runs `cargo fmt --check` on this crate, and fails with the difference when the crate is not formatted.
#[test]
fn crate_is_rustfmt_clean() {
    let manifest = concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml");
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let out = Command::new(cargo)
        .args([
            "fmt",
            "--check",
            "-p",
            env!("CARGO_PKG_NAME"),
            "--manifest-path",
            manifest,
        ])
        .output()
        .expect("cargo fmt could not be started (install rustfmt: rustup component add rustfmt)");
    assert!(
        out.status.success(),
        "cargo fmt --check failed; run `cargo fmt -p {}` in {}\n{}{}",
        env!("CARGO_PKG_NAME"),
        env!("CARGO_MANIFEST_DIR"),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
}
