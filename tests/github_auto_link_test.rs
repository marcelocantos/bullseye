// Copyright 2026 Marcelo Cantos
// SPDX-License-Identifier: Apache-2.0

//! Executable regression net; the standing live journey uses --real separately.
#![cfg(feature = "github-issues")]

#[test]
fn every_linked_issue_keeps_following_without_a_po_or_per_ledger_opt_out() {
    let output = std::process::Command::new("uv")
        .args(["run", "--script", "scripts/github-auto-link-journey.py"])
        .env("BULLSEYE_TEST_BIN", env!("CARGO_BIN_EXE_bullseye"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
