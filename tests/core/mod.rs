// Copyright 2026 Marcelo Cantos
// SPDX-License-Identifier: Apache-2.0

// tests/core_test.rs is one cargo test binary (see ~/.claude/rust.md on
// integration-test link cost); this module tree keeps it one binary while
// splitting the source by domain so a ledger-behaviour edit searches one
// file, not 7800+ lines. Mechanical split, see 🎯T74.11.
mod support;

mod cache;
mod commit;
mod commit_mode;
mod commit_mode_concurrency;
mod commit_mode_optin;
mod context_indent_repair;
mod convergence;
mod core_api;
mod defect_hunt;
mod git_guard;
mod github;
mod id_alloc;
mod init_location;
mod model_preferences;
mod ownership_release;
mod portfolio;
mod query;
mod repo_identity;
mod reshape;
mod resolve;
mod restore;
mod retire_cas;
mod startup_summary;
mod store;
mod store_commit_persist;
mod subdivide;
mod tool_schema;
mod verify_plan;
