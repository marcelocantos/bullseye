// Copyright 2026 Marcelo Cantos
// SPDX-License-Identifier: Apache-2.0

//! Local issuepipe long-polls never occupy the clock observer or routing lock.
//! A cursor advances after ledger persistence; replay after a crash is safe.

use super::*;
use std::sync::Arc;
use tokio::{sync::Notify, task::JoinHandle};

const SOURCE_TIMEOUT_SECONDS: u64 = 70; // Provider holds a request for at most 60s.
const SOURCE_RETRY_SECONDS: u64 = 1;
/// A source that keeps failing waits up to this long between attempts (🎯T243).
const SOURCE_BACKOFF_CAP_SECONDS: u64 = 300;

/// Delay before the next attempt after `failures` consecutive failures: the
/// normal pace when healthy, doubling per failure up to the cap. A worker
/// whose checkout is gone used to retry every second forever, each attempt
/// spawning git and re-reading the attention state under its lock.
fn source_delay(failures: u32) -> Duration {
    let seconds = SOURCE_RETRY_SECONDS
        .saturating_mul(1_u64 << failures.min(16))
        .min(SOURCE_BACKOFF_CAP_SECONDS);
    Duration::from_secs(seconds)
}

#[derive(Debug, Deserialize, Serialize)]
struct Export {
    repo_id: i64,
    revision: u64,
    issues: Vec<crate::github_issues::MasterIssue>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Source {
    Manual(OwnerConfig),
    Automatic {
        key: String,
        generation: u64,
        mirror: Mirror,
    },
}

impl Source {
    fn mirror(&self) -> &Mirror {
        match self {
            Self::Manual(config) => config.mirror.as_ref().expect("selected manual mirror"),
            Self::Automatic { mirror, .. } => mirror,
        }
    }

    fn automatic<'a>(&self, state: &'a link::State, ledger: &Path) -> Option<&'a link::Ledger> {
        let Self::Automatic {
            key, generation, ..
        } = self
        else {
            return None;
        };
        state
            .ledgers
            .get(ledger)
            .filter(|s| s.generation == *generation && s.connection_key().as_ref() == Some(key))
    }
}

pub(super) struct Workers {
    path: PathBuf,
    changed: Arc<Notify>,
    tasks: BTreeMap<(PathBuf, i64), (Source, JoinHandle<()>)>,
}

impl Workers {
    pub(super) fn new(path: PathBuf, changed: Arc<Notify>) -> Self {
        Self {
            path,
            changed,
            tasks: BTreeMap::new(),
        }
    }

    pub(super) async fn refresh(&mut self) -> Result<(), String> {
        let path = self.path.clone();
        let wanted = tokio::task::spawn_blocking(move || {
            let document = read_document(&path)?;
            let mut wanted = BTreeMap::new();
            let mut manual = BTreeSet::new();
            for (ledger, watch) in document.routes {
                if watch.config.validate().is_ok()
                    && let Some(mirror) = &watch.config.mirror
                {
                    for repo in &mirror.repo_ids {
                        manual.insert((ledger.clone(), *repo));
                        if mirror.long_poll {
                            wanted.insert(
                                (ledger.clone(), *repo),
                                Source::Manual(watch.config.clone()),
                            );
                        }
                    }
                }
            }
            for (ledger, repo, source) in link::subscriptions(&path)? {
                if !manual.contains(&(ledger.clone(), repo)) {
                    wanted.insert((ledger, repo), source);
                }
            }
            if wanted.len() > MAX_MIRROR_WORKERS + link::MAX_LEDGERS {
                return Err("total source subscription limit exceeded".to_string());
            }
            Ok(wanted)
        })
        .await
        .map_err(|_| "source configuration task failed")??;
        self.tasks.retain(|key, (config, task)| {
            if wanted.get(key) == Some(config) && !task.is_finished() {
                true
            } else {
                task.abort();
                false
            }
        });
        for ((ledger, repo), config) in wanted {
            self.tasks.entry((ledger.clone(), repo)).or_insert_with(|| {
                let task = tokio::spawn(run(
                    self.path.clone(),
                    ledger,
                    repo,
                    config.clone(),
                    self.changed.clone(),
                ));
                (config, task)
            });
        }
        Ok(())
    }
}

impl Drop for Workers {
    fn drop(&mut self) {
        for (_, task) in self.tasks.values() {
            task.abort();
        }
    }
}

async fn fetch(
    client: &reqwest::Client,
    mirror: &Mirror,
    repo: i64,
    cursor: Option<u64>,
    token: String,
) -> Result<Export, String> {
    let mut request = client
        .get(format!(
            "{}/v1/repos/{repo}/issues",
            mirror.url.trim_end_matches('/')
        ))
        .bearer_auth(token);
    if let Some(revision) = cursor {
        request = request.query(&[("wait_after", revision)]);
    }
    let mut response = request
        .send()
        .await
        .map_err(|_| "local issuepipe request failed")?;
    if !response.status().is_success() {
        return Err(format!(
            "local issuepipe HTTP {}",
            response.status().as_u16()
        ));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "cannot read local issuepipe export")?
    {
        if chunk.len() > (MAX_SOURCE_BYTES as usize).saturating_sub(bytes.len()) {
            return Err("local issuepipe export exceeds 16 MiB".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    let export: Export =
        serde_json::from_slice(&bytes).map_err(|_| "invalid local issuepipe export")?;
    if export.repo_id != repo
        || export
            .issues
            .iter()
            .any(|issue| issue.repo_id != repo || issue.rev > export.revision)
    {
        return Err("local issuepipe export identity/revision mismatch".into());
    }
    Ok(export)
}

fn cursor(
    path: &Path,
    ledger: &Path,
    config: &Source,
    repo: i64,
) -> Result<Option<Option<u64>>, String> {
    let document = document_snapshot(path)?;
    match config {
        Source::Manual(config) => Ok(document
            .routes
            .get(ledger)
            .filter(|watch| &watch.config == config)
            .map(|watch| watch.observation.mirror_revisions.get(&repo).copied())),
        Source::Automatic { .. } => {
            if document
                .routes
                .get(ledger)
                .and_then(|w| w.config.mirror.as_ref())
                .is_some_and(|m| m.repo_ids.contains(&repo))
            {
                return Ok(None);
            }
            let state = link::snapshot(path)?;
            let Some(source) = config.automatic(&state, ledger) else {
                return Ok(None);
            };
            if link::github_repo(&source.checkout, ledger) != source.repo {
                return Err(
                    "GitHub origin changed or unavailable; rediscover this ledger before importing"
                        .into(),
                );
            }
            Ok(Some(source.revisions.get(&repo).copied()))
        }
    }
}

fn apply_export(
    path: &Path,
    ledger: &Path,
    config: &Source,
    export: Export,
) -> Result<bool, String> {
    let Some(cursor) = cursor(path, ledger, config, export.repo_id)? else {
        return Ok(false);
    };
    if cursor.is_some_and(|old| export.revision < old) {
        return Err("local issuepipe revision regressed; cursor retained".into());
    }
    // A checkout can roll back ledger evidence without rolling back this
    // private cursor. Equal-revision complete snapshots must heal that too.
    let mut projected = load_ledger(ledger)?;
    let planned = crate::github_issues::apply_issues(
        &mut projected,
        &export.issues,
        Local::now().date_naive(),
    )?;
    let mut changed = false;
    if planned.created > 0 || planned.updated > 0 {
        crate::handler::ensure_mutation_allowed(ledger, &ledger.to_string_lossy())
            .map_err(|e| e.to_string())?;
        // Persist first. A crash before cursor persistence replays this complete
        // export; per-issue revisions make the ledger update idempotent.
        let stats = crate::store::with_locked_mutation(ledger, |file| {
            crate::github_issues::apply_issues(file, &export.issues, Local::now().date_naive())
        })
        .map_err(|_| "cannot persist issuepipe evidence; cursor retained")?;
        changed = stats.created > 0 || stats.updated > 0;
    }
    match config {
        Source::Manual(config) => {
            let _lock = lock(path)?;
            let mut document = read_document(path)?;
            if let Some(watch) = document.routes.get_mut(ledger)
                && &watch.config == config
            {
                if watch.observation.mirror_revisions.get(&export.repo_id) == Some(&export.revision)
                    && !watch
                        .observation
                        .mirror_errors
                        .contains_key(&export.repo_id)
                {
                    return Ok(changed);
                }
                watch
                    .observation
                    .mirror_revisions
                    .entry(export.repo_id)
                    .and_modify(|r| *r = (*r).max(export.revision))
                    .or_insert(export.revision);
                watch.observation.mirror_errors.remove(&export.repo_id);
                save(path, &document)?;
            }
        }
        Source::Automatic { .. } => {
            let _lock = link::acquire(path)?;
            let mut state = link::read(path)?;
            if config.automatic(&state, ledger).is_some() {
                let source = state
                    .ledgers
                    .get_mut(ledger)
                    .expect("selected automatic source");
                if source.revisions.get(&export.repo_id) == Some(&export.revision)
                    && !source.errors.contains_key(&export.repo_id)
                {
                    return Ok(changed);
                }
                source
                    .revisions
                    .entry(export.repo_id)
                    .and_modify(|r| *r = (*r).max(export.revision))
                    .or_insert(export.revision);
                source.errors.remove(&export.repo_id);
                link::write(path, &state)?;
            }
        }
    }
    Ok(changed)
}

fn record_error(
    path: &Path,
    ledger: &Path,
    config: &Source,
    repo: i64,
    error: String,
) -> Result<(), String> {
    match config {
        Source::Manual(config) => {
            let _lock = lock(path)?;
            let mut document = read_document(path)?;
            if let Some(watch) = document.routes.get_mut(ledger)
                && &watch.config == config
            {
                if watch.observation.mirror_errors.get(&repo) == Some(&error) {
                    return Ok(());
                }
                watch.observation.mirror_errors.insert(repo, error);
                save(path, &document)?;
            }
        }
        Source::Automatic { .. } => {
            let _lock = link::acquire(path)?;
            let mut state = link::read(path)?;
            if config.automatic(&state, ledger).is_some() {
                if state.ledgers[ledger].errors.get(&repo) == Some(&error) {
                    return Ok(());
                }
                state
                    .ledgers
                    .get_mut(ledger)
                    .expect("selected source")
                    .errors
                    .insert(repo, error);
                link::write(path, &state)?;
            }
        }
    }
    Ok(())
}

async fn run(path: PathBuf, ledger: PathBuf, repo: i64, config: Source, changed: Arc<Notify>) {
    let client = match reqwest::Client::builder()
        .no_proxy()
        .connect_timeout(Duration::from_secs(NETWORK_SECONDS))
        .timeout(Duration::from_secs(SOURCE_TIMEOUT_SECONDS))
        .redirect(reqwest::redirect::Policy::none())
        .build()
    {
        Ok(client) => client,
        Err(_) => {
            eprintln!("attention source: cannot create local HTTP client");
            return;
        }
    };
    let mirror = config.mirror();
    let mut failures: u32 = 0;
    loop {
        let started = tokio::time::Instant::now();
        let (state_path, source_ledger, source_config) =
            (path.clone(), ledger.clone(), config.clone());
        let prepared = tokio::task::spawn_blocking(move || -> Result<_, String> {
            let Some(cursor) = cursor(&state_path, &source_ledger, &source_config, repo)? else {
                return Ok(None);
            };
            let token = secure_text(&source_config.mirror().token_file)?;
            Ok(Some((cursor, token)))
        })
        .await
        .map_err(|_| "source preparation task failed".to_string())
        .and_then(|r| r);
        let fetched = match prepared {
            Ok(Some((current, token))) => fetch(&client, mirror, repo, current, token).await,
            Ok(None) => return,
            Err(error) => Err(error),
        };
        let result = match fetched {
            Ok(export) => {
                let (path, ledger, config) = (path.clone(), ledger.clone(), config.clone());
                tokio::task::spawn_blocking(move || apply_export(&path, &ledger, &config, export))
                    .await
                    .map_err(|_| "source persistence task failed".to_string())
                    .and_then(|r| r)
            }
            Err(error) => Err(error),
        };
        match result {
            Ok(changed_ledger) => {
                failures = 0;
                if changed_ledger {
                    changed.notify_one();
                }
            }
            Err(error) => {
                failures = failures.saturating_add(1);
                let (path, ledger, config) = (path.clone(), ledger.clone(), config.clone());
                if let Err(error) = tokio::task::spawn_blocking(move || {
                    record_error(&path, &ledger, &config, repo, error)
                })
                .await
                .unwrap_or_else(|_| Err("source error task failed".into()))
                {
                    eprintln!("attention source: {error}");
                }
            }
        }
        // A normal unchanged response held for 60s needs no extra delay.
        // Bound retries and protect against a server returning unchanged
        // snapshots immediately instead of honoring wait_after.
        tokio::time::sleep_until(started + source_delay(failures)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 🎯T243: a source that keeps failing slows to the cap; a success
    /// returns it to the normal pace.
    #[test]
    fn failing_source_backs_off_to_the_cap() {
        assert_eq!(source_delay(0), Duration::from_secs(SOURCE_RETRY_SECONDS));
        assert_eq!(source_delay(1), Duration::from_secs(2));
        assert_eq!(
            source_delay(9),
            Duration::from_secs(SOURCE_BACKOFF_CAP_SECONDS)
        );
        assert_eq!(
            source_delay(u32::MAX),
            Duration::from_secs(SOURCE_BACKOFF_CAP_SECONDS)
        );
        // Attempts by a permanently failing source over one hour: the old loop
        // made about 3600; with backoff it settles at one per cap interval.
        let (mut elapsed, mut attempts, mut failures) = (0_u64, 0_u32, 0_u32);
        while elapsed < 3600 {
            attempts += 1;
            failures += 1;
            elapsed += source_delay(failures).as_secs();
        }
        assert!(attempts <= 20, "{attempts} attempts in an hour");
    }
    use crate::github_issues::MasterIssue;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn setup() -> (tempfile::TempDir, PathBuf, PathBuf, OwnerConfig) {
        let dir = tempfile::tempdir().unwrap();
        let ledger = dir.path().join("bullseye.yaml");
        std::fs::write(&ledger, include_str!("../../tests/fixtures/bullseye.yaml")).unwrap();
        let ledger = ledger.canonicalize().unwrap();
        let path = dir.path().join("state/routes.yaml");
        let config = OwnerConfig {
            owner_thread: "test-po".into(),
            webhook_file: dir.path().join("webhook"),
            due_soon_days: 3,
            min_interval_secs: 1,
            check_ins: BTreeMap::new(),
            mirror: Some(Mirror {
                url: "http://127.0.0.1:1".into(),
                token_file: dir.path().join("token"),
                repo_ids: BTreeSet::from([42]),
                interval_secs: 60,
                long_poll: true,
            }),
        };
        let _lock = lock(&path).unwrap();
        let mut document = read_document(&path).unwrap();
        document.routes.insert(
            ledger.clone(),
            Watch {
                observation: Observation {
                    config_hash: hash(&config),
                    targets: semantic(&load_ledger(&ledger).unwrap()),
                    ..Default::default()
                },
                config: config.clone(),
            },
        );
        save(&path, &document).unwrap();
        (dir, path, ledger, config)
    }

    fn export(revision: u64) -> Export {
        Export {
            repo_id: 42,
            revision,
            issues: vec![MasterIssue {
                issue_node_id: "I_stable".into(),
                repo_id: 42,
                number: 7,
                title: "Source evidence".into(),
                body: "Original evidence".into(),
                state: "open".into(),
                rev: revision,
                ..Default::default()
            }],
        }
    }

    #[test]
    fn adding_long_poll_preserves_the_legacy_configuration_fingerprint() {
        // Frozen v0.64.0 struct serialization order, before the optional flag.
        let legacy = r#"{"owner_thread":"po","webhook_file":"/private/hook","due_soon_days":3,"min_interval_secs":60,"check_ins":{},"mirror":{"url":"http://127.0.0.1:1234","token_file":"/private/token","repo_ids":[42],"interval_secs":60}}"#;
        let loaded: OwnerConfig = serde_json::from_str(legacy).unwrap();
        assert_eq!(serde_json::to_string(&loaded).unwrap(), legacy);
        assert_eq!(
            hash(&loaded),
            format!("{:x}", Sha256::digest(legacy.as_bytes()))
        );
    }

    #[test]
    fn cursor_follows_successful_write_and_replay_does_not_change_evidence() {
        let (_dir, path, ledger, config) = setup();
        let original = std::fs::read(&ledger).unwrap();
        std::fs::write(&ledger, "targets: [broken").unwrap();
        assert!(apply_export(&path, &ledger, &Source::Manual(config.clone()), export(1)).is_err());
        assert_eq!(
            cursor(&path, &ledger, &Source::Manual(config.clone()), 42).unwrap(),
            Some(None)
        );
        std::fs::write(&ledger, original).unwrap();
        assert!(apply_export(&path, &ledger, &Source::Manual(config.clone()), export(1)).unwrap());
        assert_eq!(
            cursor(&path, &ledger, &Source::Manual(config.clone()), 42).unwrap(),
            Some(Some(1))
        );
        let persisted = std::fs::read(&ledger).unwrap();
        let mut replay = export(1);
        replay.issues[0].body = "A stale response must not overwrite evidence".into();
        assert!(!apply_export(&path, &ledger, &Source::Manual(config.clone()), replay).unwrap());
        assert_eq!(std::fs::read(&ledger).unwrap(), persisted);
        // Simulate the crash window after ledger write but before cursor save.
        let mut document = read_document(&path).unwrap();
        document
            .routes
            .get_mut(&ledger)
            .unwrap()
            .observation
            .mirror_revisions
            .clear();
        save(&path, &document).unwrap();
        assert!(!apply_export(&path, &ledger, &Source::Manual(config.clone()), export(1)).unwrap());
        assert_eq!(std::fs::read(&ledger).unwrap(), persisted);
        assert!(apply_export(&path, &ledger, &Source::Manual(config.clone()), export(0)).is_err());
        assert_eq!(
            cursor(&path, &ledger, &Source::Manual(config.clone()), 42).unwrap(),
            Some(Some(1))
        );
    }

    #[test]
    fn unsafe_checkout_keeps_evidence_and_cursor_until_the_branch_returns() {
        let (dir, path, ledger, config) = setup();
        for args in [
            vec!["init", "-q"],
            vec!["add", "bullseye.yaml"],
            vec![
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.com",
                "commit",
                "-qm",
                "Fixture",
            ],
            vec!["checkout", "-qb", "attention-test"],
            vec!["checkout", "--detach", "-q"],
        ] {
            assert!(
                std::process::Command::new("git")
                    .args(args)
                    .current_dir(dir.path())
                    .output()
                    .unwrap()
                    .status
                    .success()
            );
        }
        let bytes = std::fs::read(&ledger).unwrap();
        assert!(
            apply_export(&path, &ledger, &Source::Manual(config.clone()), export(1))
                .unwrap_err()
                .contains("detached HEAD")
        );
        assert_eq!(std::fs::read(&ledger).unwrap(), bytes);
        assert_eq!(
            cursor(&path, &ledger, &Source::Manual(config.clone()), 42).unwrap(),
            Some(None)
        );
        assert!(
            std::process::Command::new("git")
                .args(["checkout", "-q", "attention-test"])
                .current_dir(dir.path())
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(apply_export(&path, &ledger, &Source::Manual(config.clone()), export(1)).unwrap());
        assert_eq!(
            cursor(&path, &ledger, &Source::Manual(config.clone()), 42).unwrap(),
            Some(Some(1))
        );
    }

    #[test]
    fn unchanged_full_export_restores_evidence_removed_by_checkout() {
        let (_dir, path, ledger, config) = setup();
        let before = std::fs::read(&ledger).unwrap();
        assert!(apply_export(&path, &ledger, &Source::Manual(config.clone()), export(1)).unwrap());
        std::fs::write(&ledger, before).unwrap();
        assert!(apply_export(&path, &ledger, &Source::Manual(config.clone()), export(1)).unwrap());
        assert!(load_ledger(&ledger).unwrap().targets.contains_key("GH42-7"));
        assert_eq!(
            cursor(&path, &ledger, &Source::Manual(config.clone()), 42).unwrap(),
            Some(Some(1))
        );
    }

    #[test]
    fn revision_zero_is_a_baseline_and_cancelled_routes_do_not_apply() {
        let (_dir, path, ledger, config) = setup();
        assert!(apply_export(&path, &ledger, &Source::Manual(config.clone()), export(0)).unwrap());
        assert!(load_ledger(&ledger).unwrap().targets.contains_key("GH42-7"));
        assert_eq!(
            cursor(&path, &ledger, &Source::Manual(config.clone()), 42).unwrap(),
            Some(Some(0))
        );
        let before = std::fs::read(&ledger).unwrap();
        let mut document = read_document(&path).unwrap();
        document.routes.remove(&ledger);
        save(&path, &document).unwrap();
        assert!(!apply_export(&path, &ledger, &Source::Manual(config.clone()), export(2)).unwrap());
        assert_eq!(std::fs::read(&ledger).unwrap(), before);
    }

    async fn request(stream: &mut tokio::net::TcpStream) -> (String, Vec<u8>) {
        let mut bytes = Vec::new();
        loop {
            let mut chunk = [0; 4096];
            let n = stream.read(&mut chunk).await.unwrap();
            assert!(n > 0, "request closed before headers");
            bytes.extend_from_slice(&chunk[..n]);
            assert!(bytes.len() < 2 * 1024 * 1024);
            if let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                let header = String::from_utf8(bytes[..end].to_vec()).unwrap();
                let size: usize = header
                    .lines()
                    .find_map(|line| {
                        line.split_once(':')
                            .filter(|(key, _)| key.eq_ignore_ascii_case("content-length"))
                            .map(|(_, value)| value.trim().parse().unwrap())
                    })
                    .unwrap_or(0);
                while bytes.len() < end + 4 + size {
                    let n = stream.read(&mut chunk).await.unwrap();
                    assert!(n > 0);
                    bytes.extend_from_slice(&chunk[..n]);
                }
                return (header, bytes[end + 4..end + 4 + size].to_vec());
            }
        }
    }

    async fn response(stream: &mut tokio::net::TcpStream, body: &str) {
        stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
    }

    #[tokio::test]
    async fn held_source_does_not_block_clock_delivery_and_shutdown_cancels_wait() {
        let (dir, path, ledger, mut config) = setup();
        let source = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let receiver = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let token = dir.path().join("token");
        std::fs::write(&token, "fake-local-token").unwrap();
        let hook = dir.path().join("webhook");
        std::fs::write(
            &hook,
            format!("http://{}/hook", receiver.local_addr().unwrap()),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for p in [&token, &hook] {
                std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o600)).unwrap();
            }
        }
        config.mirror.as_mut().unwrap().url = format!("http://{}", source.local_addr().unwrap());
        config.check_ins.insert("T1".into(), 1);
        let mut document = read_document(&path).unwrap();
        let watch = document.routes.get_mut(&ledger).unwrap();
        watch.config = config.clone();
        watch.observation.config_hash = hash(&config);
        save(&path, &document).unwrap();
        let (held_tx, held_rx) = tokio::sync::oneshot::channel();
        let (closed_tx, closed_rx) = tokio::sync::oneshot::channel();
        let source_task = tokio::spawn(async move {
            let (mut stream, _) = source.accept().await.unwrap();
            let (header, _) = request(&mut stream).await;
            assert!(header.starts_with("GET /v1/repos/42/issues HTTP/"));
            assert!(!header.contains("wait_after"));
            assert!(
                header
                    .to_ascii_lowercase()
                    .contains("authorization: bearer fake-local-token")
            );
            response(&mut stream, r#"{"repo_id":42,"revision":0,"issues":[]}"#).await;
            drop(stream);
            let (mut stream, _) = source.accept().await.unwrap();
            let (header, _) = request(&mut stream).await;
            assert!(header.starts_with("GET /v1/repos/42/issues?wait_after=0 HTTP/"));
            held_tx.send(()).unwrap();
            // No response: this is the provider's held 60s long-poll.
            let mut byte = [0];
            let result = stream.read(&mut byte).await;
            closed_tx.send(result.is_ok_and(|n| n == 0)).unwrap();
        });
        let receiver_task = tokio::spawn(async move {
            let (mut stream, _) = receiver.accept().await.unwrap();
            let (_, body) = request(&mut stream).await;
            let event: Event = serde_json::from_slice(&body).unwrap();
            response(&mut stream, "{}").await;
            event
        });
        let changed = Arc::new(Notify::new());
        let mut workers = Workers::new(path.clone(), changed);
        workers.refresh().await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), held_rx)
            .await
            .unwrap()
            .unwrap();
        // Use the real observer/delivery path while the async source waits.
        let first_path = path.clone();
        tokio::task::spawn_blocking(move || tick_path(&first_path, 100, Local::now().date_naive()))
            .await
            .unwrap()
            .unwrap();
        let second_path = path.clone();
        tokio::task::spawn_blocking(move || {
            tick_path(&second_path, 102, Local::now().date_naive())
        })
        .await
        .unwrap()
        .unwrap();
        let event = tokio::time::timeout(Duration::from_secs(5), receiver_task)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(event.reasons.len(), 1);
        assert_eq!(event.reasons[0].kind, "target_check_in");
        assert_eq!(
            read_document(&path).unwrap().routes[&ledger]
                .observation
                .delivered,
            1
        );
        drop(workers);
        assert!(
            tokio::time::timeout(Duration::from_secs(2), closed_rx)
                .await
                .unwrap()
                .unwrap()
        );
        source_task.await.unwrap();
    }
}
