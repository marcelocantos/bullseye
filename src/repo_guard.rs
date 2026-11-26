// Copyright 2026 Marcelo Cantos
// SPDX-License-Identifier: Apache-2.0

//! Refuse mutations in unsafe repo states (🎯T24).
//!
//! When a mutating tool writes `bullseye.yaml` from a directory that
//! turns out to be a *submodule* clone of the target repo — or a
//! working tree with detached HEAD — the ledger lands in a worktree
//! nobody pushes. The user later finds the work "lost" on a dangling
//! local branch in a worktree they didn't realise was being mutated.
//!
//! This module is the early-refusal step: every mutating handler calls
//! [`check_mutation_allowed`] before reading or writing the targets
//! file. If the repo is in either of the unsafe states, we return a
//! typed [`MutationGuard`] error that the handler converts to an MCP
//! error response. Read-only handlers (`list`, `frontier`, `get`,
//! `summary`, `graph`, `validate`, etc.) deliberately bypass this
//! check — agents doing research from inside a parent project's
//! submodule should still be able to see targets.
//!
//! The check is run against the *repo containing the discovered
//! `bullseye.yaml`*, NOT the agent's caller-supplied `cwd` (which may
//! be deeper). `git rev-parse --show-superproject-working-tree` walks
//! up from the given directory and reports a non-empty path when the
//! current repo is itself nested as a submodule of another.

use std::path::{Path, PathBuf};

use crate::bounded::{GIT_QUERY_TIMEOUT, GitQueryError, git_query, git_query_detailed};

/// Guard error: the repo containing `bullseye.yaml` is in a state
/// where writing the ledger would silently lose work.
///
/// Render via [`MutationGuard::message`] for the actionable text the
/// agent (and human reading the error) sees.
#[derive(Debug, Clone)]
pub enum MutationGuard {
    /// The repo is a submodule of another project. The write lands
    /// in the submodule worktree, not the canonical clone the user
    /// expects.
    Submodule {
        /// Absolute path to the repo containing the discovered
        /// `bullseye.yaml`.
        repo_root: PathBuf,
        /// Absolute path of the parent project's working tree (the
        /// output of `git rev-parse --show-superproject-working-tree`).
        superproject: PathBuf,
        /// Suggested canonical clone location for the mutating call,
        /// derived from the repo's `origin` remote URL when available.
        /// `None` if the repo has no usable remote.
        suggested_path: Option<PathBuf>,
    },
    /// HEAD is detached (the repo is at a tag, an arbitrary SHA, or a
    /// dangling commit). The ledger write sits on a checkout with no
    /// branch and no upstream.
    DetachedHead {
        /// Absolute path to the repo containing the discovered
        /// `bullseye.yaml`.
        repo_root: PathBuf,
        /// SHA of the current HEAD (short form when available, full
        /// SHA otherwise).
        current_sha: String,
    },
    /// Commit mode is on but [`crate::commit_mode::integration_ref_name`]
    /// is not a movable branch ref (bare SHA / short branch name / missing ref).
    DetachedIntegrationRef {
        repo_root: PathBuf,
        ref_name: String,
        reason: String,
    },
    /// git did not answer. A timeout or a non-zero `rev-parse` is not
    /// "there is no repo", and a `symbolic-ref` that never exits is not
    /// detached HEAD (defect hunt 2026-11-20 #12 and #13). The write
    /// stops until git answers.
    GitUnavailable { repo_root: PathBuf, reason: String },
}

impl MutationGuard {
    /// Render the guard as an actionable error message naming the
    /// actual cwd, the offending state, and how to retry. The message
    /// is the wire-level error the agent sees, so wording matters —
    /// it must be specific enough that the next call goes somewhere
    /// useful.
    pub fn message(&self, cwd: &Path) -> String {
        match self {
            MutationGuard::Submodule {
                repo_root,
                superproject,
                suggested_path,
            } => {
                let mut msg = format!(
                    "bullseye refuses to mutate targets here: the repo at {repo} is a \
                     submodule of {sup}. Writing the ledger here would land in this \
                     submodule worktree and never reach the canonical clone, so the \
                     user would later find the work \"lost\".\n\
                     \n\
                     cwd was: {cwd}\n\
                     submodule repo: {repo}\n\
                     superproject:   {sup}",
                    repo = repo_root.display(),
                    sup = superproject.display(),
                    cwd = cwd.display(),
                );
                if let Some(canonical) = suggested_path {
                    msg.push_str(&format!(
                        "\n\nRetry from the canonical clone, e.g.\n  \
                         cd {canonical} && <re-issue the mutation>\n\
                         (or pass that path as the `cwd` parameter).",
                        canonical = canonical.display(),
                    ));
                } else {
                    msg.push_str(
                        "\n\nThe repo has no `origin` remote configured, so bullseye \
                         can't suggest a canonical path. Locate the canonical clone \
                         manually and re-issue the mutation with its path as `cwd`.",
                    );
                }
                msg
            }
            MutationGuard::DetachedHead {
                repo_root,
                current_sha,
            } => format!(
                "bullseye refuses to mutate targets here: the repo at {repo} has \
                 detached HEAD (currently at {sha}). Writing the ledger here would \
                 sit on a checkout with no branch and no upstream, so the work \
                 would be invisible to the rest of the project.\n\
                 \n\
                 cwd was: {cwd}\n\
                 repo:    {repo}\n\
                 \n\
                 Check out a named branch first (e.g. `git -C {repo} checkout master`, \
                 or create a new branch with `git -C {repo} switch -c <name>`) and \
                 re-issue the mutation.",
                repo = repo_root.display(),
                sha = current_sha,
                cwd = cwd.display(),
            ),
            MutationGuard::DetachedIntegrationRef {
                repo_root,
                ref_name,
                reason,
            } => format!(
                "bullseye refuses commit-mode mutation: integration ref `{ref}` is not \
                 usable ({reason}). Commit mode moves a named git ref via CAS; set \
                 {env}=refs/heads/master (or another full refs/… name that exists in \
                 this repo), not a bare commit SHA or short branch name.\n\
                 \n\
                 cwd was: {cwd}\n\
                 repo:    {repo}",
                ref = ref_name,
                reason = reason,
                env = crate::commit_mode::INTEGRATION_REF_ENV,
                cwd = cwd.display(),
                repo = repo_root.display(),
            ),
            MutationGuard::GitUnavailable { repo_root, reason } => format!(
                "bullseye refuses to mutate targets here: git did not answer \
                 for the repo at {repo} ({reason}). The detached-HEAD guard \
                 cannot tell a healthy branch from a checkout that must not \
                 be written, so the write stops.\n\
                 \n\
                 cwd was: {cwd}\n\
                 repo:    {repo}\n\
                 \n\
                 Retry once `git rev-parse` and `git symbolic-ref` answer.",
                repo = repo_root.display(),
                reason = reason,
                cwd = cwd.display(),
            ),
        }
    }
}

/// Refuse the mutation if the repo containing `bullseye.yaml` is in an
/// unsafe state for writing the ledger.
///
/// `repo_root` is the directory containing the discovered
/// `bullseye.yaml` — i.e. the working tree that would receive the
/// write. NOT the caller's `cwd`, which may sit deeper in the same
/// tree (or in a different one entirely if the file was resolved via
/// the external shadow root).
///
/// Returns:
///
/// - `Ok(())` if the repo is on a named branch in a non-submodule
///   working tree — or if `repo_root` isn't inside a git repo at all
///   (e.g. shadow-root files have no git, so there's nothing to
///   guard).
/// - `Err(MutationGuard::Submodule { .. })` if `git rev-parse
///   --show-superproject-working-tree` returns a non-empty path.
/// - `Err(MutationGuard::DetachedHead { .. })` if `git symbolic-ref -q
///   HEAD` runs and exits non-zero (HEAD doesn't resolve to a named ref).
/// - `Err(MutationGuard::GitUnavailable { .. })` if those probes time
///   out, fail to spawn, or `rev-parse` fails for a reason other than
///   "not a repository".
///
/// The submodule check is evaluated first; a submodule worktree with
/// detached HEAD reports as Submodule (the more actionable error: fix
/// the cwd, not the branch).
pub fn check_mutation_allowed(repo_root: &Path) -> Result<(), MutationGuard> {
    // No git repo at all → nothing to guard. Refusing here would
    // block valid external-shadow-tree usage. A git that fails is
    // not that case: exit 1 used to look like "not a repo" and the
    // write was allowed on a detached checkout (defect hunt #12).
    if !git_repo_or_unavailable(repo_root)? {
        return Ok(());
    }

    if let Some(superproject) = superproject_working_tree(repo_root) {
        return Err(MutationGuard::Submodule {
            repo_root: repo_root.to_path_buf(),
            superproject,
            suggested_path: suggested_canonical_path(repo_root),
        });
    }

    // A symbolic-ref that ran and exited non-zero is detached HEAD.
    // A timeout or a spawn failure is the same closed failure as a
    // rev-parse that did not answer (defect hunt #13). The old code
    // treated every `None` as detached, including that timeout.
    if is_detached_head(repo_root).map_err(|err| git_unavailable(repo_root, err))? {
        let current_sha = current_head_sha(repo_root).unwrap_or_else(|| "<unknown>".to_string());
        return Err(MutationGuard::DetachedHead {
            repo_root: repo_root.to_path_buf(),
            current_sha,
        });
    }

    Ok(())
}

/// When commit mode would persist, refuse an integration ref that is not a
/// movable `refs/…` name or does not resolve in `repo_root` (🎯T100.4).
pub fn check_commit_mode_integration_ref(
    repo_root: &Path,
    ref_name: &str,
) -> Result<(), MutationGuard> {
    if !git_repo_or_unavailable(repo_root)? {
        return Ok(());
    }
    if let Err(reason) = crate::commit_mode::integration_ref_allowed(ref_name) {
        return Err(MutationGuard::DetachedIntegrationRef {
            repo_root: repo_root.to_path_buf(),
            ref_name: ref_name.to_string(),
            reason,
        });
    }
    if let Err(e) = crate::commit_mode::integration_ref_resolves(repo_root, ref_name) {
        return Err(MutationGuard::DetachedIntegrationRef {
            repo_root: repo_root.to_path_buf(),
            ref_name: ref_name.to_string(),
            reason: e.to_string(),
        });
    }
    Ok(())
}

/// `Ok(true)` inside a work tree, `Ok(false)` when git says this is
/// not a repository (or prints something other than `true`), and
/// `Ok(false)` when `dir` does not exist. External init probes the
/// shadow directory before creating it; `git -C` on that path exits
/// with "cannot change to …: No such file or directory", which is not
/// "not a git repository", and refusing it blocked every external
/// ledger. A missing path is not a checkout. Any other failure —
/// timeout, spawn, or exit 1 from a directory that is there — is
/// `Err`, so the caller fails closed instead of treating a broken git
/// as "no repo" (defect hunt #12).
fn is_git_repo(dir: &Path) -> Result<bool, GitQueryError> {
    match std::fs::metadata(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => {
            return Err(GitQueryError::Failed(format!(
                "failed to inspect {}: {e}",
                dir.display()
            )));
        }
        Ok(meta) if !meta.is_dir() => return Ok(false),
        Ok(_) => {}
    }
    match git_query_detailed(
        dir,
        &["rev-parse", "--is-inside-work-tree"],
        GIT_QUERY_TIMEOUT,
    ) {
        Ok(answer) => Ok(answer.trim() == "true"),
        Err(GitQueryError::NotARepo) => Ok(false),
        Err(err) => Err(err),
    }
}

fn git_repo_or_unavailable(repo_root: &Path) -> Result<bool, MutationGuard> {
    is_git_repo(repo_root).map_err(|err| git_unavailable(repo_root, err))
}

fn git_unavailable(repo_root: &Path, err: GitQueryError) -> MutationGuard {
    MutationGuard::GitUnavailable {
        repo_root: repo_root.to_path_buf(),
        reason: err.to_string(),
    }
}

/// Return the absolute path of the parent project's working tree if
/// `dir`'s repo is a submodule, or `None` if it isn't (or git can't
/// be invoked). Wraps `git rev-parse --show-superproject-working-tree`,
/// which prints the parent path on success and an empty string for
/// non-submodule repos.
fn superproject_working_tree(dir: &Path) -> Option<PathBuf> {
    let s = git_query(
        dir,
        &["rev-parse", "--show-superproject-working-tree"],
        GIT_QUERY_TIMEOUT,
    )?;
    let trimmed = s.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(PathBuf::from(trimmed))
    }
}

/// `Ok(true)` when `git symbolic-ref -q HEAD` runs and exits non-zero:
/// HEAD is not a named ref. `Ok(false)` when it prints a ref. A timeout,
/// a spawn failure, or a disappeared waiter is `Err` — those are not
/// detached HEAD. The previous comment claimed a spawn failure was
/// "not detached"; the code treated every `None` as detached.
fn is_detached_head(dir: &Path) -> Result<bool, GitQueryError> {
    match git_query_detailed(dir, &["symbolic-ref", "-q", "HEAD"], GIT_QUERY_TIMEOUT) {
        Ok(name) => Ok(name.trim().is_empty()),
        Err(GitQueryError::Failed(reason)) if !git_answered(&reason) => {
            Err(GitQueryError::Failed(reason))
        }
        Err(GitQueryError::Failed(_)) => Ok(true),
        Err(err) => Err(err),
    }
}

/// A `symbolic-ref` that ran and exited has a `git … failed:` reason.
/// Timeout, spawn failure, and a lost waiter did not answer.
fn git_answered(reason: &str) -> bool {
    !reason.contains("timed out")
        && !reason.contains("failed to spawn")
        && !reason.contains("exited unexpectedly")
}

/// Best-effort short SHA of the current HEAD. Used purely for error
/// messages; failures fall back to the empty string at the call site.
fn current_head_sha(dir: &Path) -> Option<String> {
    let s = git_query(dir, &["rev-parse", "--short", "HEAD"], GIT_QUERY_TIMEOUT)?;
    let trimmed = s.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Suggest a canonical clone path under `~/work/<host>/<owner>/<repo>/`
/// based on the repo's `origin` remote URL. Returns `None` if there's
/// no origin, the URL doesn't look like a recognised host/owner/repo
/// shape, or `$HOME` is unset.
///
/// Recognised URL shapes:
///
/// - `git@github.com:owner/repo.git`
/// - `git@github.com:owner/repo`
/// - `https://github.com/owner/repo.git`
/// - `https://github.com/owner/repo`
/// - same patterns with other hosts (gitlab.com, bitbucket.org, …)
fn suggested_canonical_path(dir: &Path) -> Option<PathBuf> {
    let url = git_query(
        dir,
        &["config", "--get", "remote.origin.url"],
        GIT_QUERY_TIMEOUT,
    )?;
    let url = url.trim();
    if url.is_empty() {
        return None;
    }

    let segments = crate::repo_identity::remote_segments(url)?;

    let home = std::env::var("HOME").ok()?;
    let mut path = PathBuf::from(home);
    path.push("work");
    path.extend(&segments);
    Some(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use tempfile::TempDir;

    /// Initialise a git repo with a stable identity so commits don't
    /// depend on the developer's `~/.gitconfig`. Kept local rather than
    /// shared so the modules stay independently testable.
    fn git_init(dir: &Path) {
        run_git(dir, &["init", "-q", "-b", "master"]);
        run_git(dir, &["config", "user.email", "test@example.com"]);
        run_git(dir, &["config", "user.name", "Test"]);
        run_git(dir, &["config", "commit.gpgsign", "false"]);
        // Empty hooks dir so the developer's global hooks don't fire.
        let empty = dir.join(".git/empty-hooks");
        std::fs::create_dir_all(&empty).unwrap();
        run_git(dir, &["config", "core.hooksPath", empty.to_str().unwrap()]);
    }

    fn run_git(dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .expect("git invocation failed");
        if !out.status.success() {
            panic!(
                "git {args:?} failed in {dir:?}:\nstdout: {}\nstderr: {}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr),
            );
        }
    }

    #[test]
    fn allows_mutation_in_clean_branch_repo() {
        let tmp = TempDir::new().unwrap();
        git_init(tmp.path());
        std::fs::write(tmp.path().join("a.txt"), "x").unwrap();
        run_git(tmp.path(), &["add", "a.txt"]);
        run_git(tmp.path(), &["commit", "-q", "-m", "init"]);

        check_mutation_allowed(tmp.path()).expect("clean repo on master should pass");
    }

    #[test]
    fn allows_mutation_outside_git_repo() {
        // No `.git` here at all. The guard must not refuse — refusing
        // would break legitimate external-shadow-tree usage where the
        // bullseye.yaml lives outside any working tree.
        let tmp = TempDir::new().unwrap();
        check_mutation_allowed(tmp.path()).expect("non-git dir should pass");
    }

    #[test]
    fn allows_mutation_when_the_probe_path_does_not_exist() {
        // External init asks about the shadow directory before creating
        // it. That path is not a checkout.
        let tmp = TempDir::new().unwrap();
        let missing = tmp.path().join("shadow-not-created-yet");
        check_mutation_allowed(&missing).expect("a missing path is not a checkout");
    }

    #[test]
    fn refuses_mutation_in_detached_head() {
        let tmp = TempDir::new().unwrap();
        git_init(tmp.path());
        std::fs::write(tmp.path().join("a.txt"), "x").unwrap();
        run_git(tmp.path(), &["add", "a.txt"]);
        run_git(tmp.path(), &["commit", "-q", "-m", "first"]);
        // Detach HEAD by checking out the SHA directly.
        run_git(tmp.path(), &["checkout", "-q", "--detach", "HEAD"]);

        let err = check_mutation_allowed(tmp.path()).expect_err("detached HEAD must refuse");
        match err {
            MutationGuard::DetachedHead { current_sha, .. } => {
                assert!(!current_sha.is_empty(), "should report a SHA");
            }
            other => panic!("expected DetachedHead, got {other:?}"),
        }
    }

    #[test]
    fn message_names_cwd_repo_and_canonical() {
        let cwd = Path::new("/tmp/cwd-stub");
        let guard = MutationGuard::Submodule {
            repo_root: PathBuf::from("/parent/sub/bullseye"),
            superproject: PathBuf::from("/parent"),
            suggested_path: Some(PathBuf::from("/Users/x/work/github.com/o/r")),
        };
        let msg = guard.message(cwd);
        assert!(msg.contains("/tmp/cwd-stub"), "should name cwd: {msg}");
        assert!(
            msg.contains("/parent/sub/bullseye"),
            "should name repo: {msg}"
        );
        assert!(msg.contains("/parent"), "should name superproject: {msg}");
        assert!(
            msg.contains("/Users/x/work/github.com/o/r"),
            "should name canonical path: {msg}",
        );
        assert!(msg.contains("submodule"), "should mention submodule: {msg}");
    }

    #[test]
    fn message_detached_head_names_branch_recovery() {
        let cwd = Path::new("/tmp/cwd-stub");
        let guard = MutationGuard::DetachedHead {
            repo_root: PathBuf::from("/some/repo"),
            current_sha: "deadbee".to_string(),
        };
        let msg = guard.message(cwd);
        assert!(msg.contains("detached"), "should mention detached: {msg}");
        assert!(msg.contains("deadbee"), "should name SHA: {msg}");
        assert!(
            msg.contains("checkout") || msg.contains("switch"),
            "should suggest a branch checkout: {msg}",
        );
    }
}
