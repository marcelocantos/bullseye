// Copyright 2026 Marcelo Cantos
// SPDX-License-Identifier: Apache-2.0

//! Executable regression net; the standing live journey uses --real separately.
#![cfg(feature = "github-issues")]

#[test]
fn discovered_ledgers_follow_without_a_po_and_opt_out_survives_restart() {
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
