// Copyright 2026 Marcelo Cantos
// SPDX-License-Identifier: Apache-2.0

pub mod actor;
pub mod api;
pub mod apply;
pub mod attention;
pub mod bounded;
pub mod cache;
pub mod call_scope;
pub mod cli;
pub mod commit_mode;
pub mod config;
pub mod context_indent_repair;
pub mod convergence;
pub mod gatecheck;
pub mod github;
pub mod github_issues;
pub mod graph;
pub mod handler;
pub mod id_alloc;
pub mod import;
pub mod models;
pub mod ops;
pub mod portfolio;
#[cfg(feature = "sqlite")]
pub mod priorities;
pub mod repo_guard;
pub mod repo_identity;
pub mod resolve;
pub mod restore;
pub mod schema;
pub mod settings;
pub mod store;
pub mod t3_discovery;
pub mod t3_panels;
pub mod t3_plugin;
pub mod t3_posts;
pub mod t3_references;
pub mod tools;
pub mod version;
pub mod write_journal;

#[cfg(test)]
mod domain_status_tests;
