// Copyright 2026 Marcelo Cantos
// SPDX-License-Identifier: Apache-2.0

//! GitHub discovery queues durable local issuepipe connections. This file is
//! separate from owner routes: an upgrade/rollback cannot erase opt-outs, and
//! a ledger needs no nominated PO to follow its issue evidence.

use super::*;
use std::cell::Cell;

pub(super) const MAX_LEDGERS: usize = 1024;
const MAX_REPO_NAME_BYTES: usize = 1024;
#[cfg(feature = "github-issues")]
const CONNECT_SECONDS: u64 = 300;
#[cfg(feature = "github-issues")]
const RETRY_INITIAL_SECONDS: i64 = 5;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Settings {
    pub auto_link: bool,
    pub issuepipe_url: String,
    pub token_file: PathBuf,
}

impl Settings {
    pub fn validate(&self) -> Result<(), String> {
        validate_url(&self.issuepipe_url)?;
        if !self.issuepipe_url.starts_with("http://") || !self.token_file.is_absolute() {
            return Err(
                "automatic GitHub linking needs loopback HTTP and an absolute token_file".into(),
            );
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Ledger {
    pub repo: Option<String>,
    pub checkout: PathBuf,
    pub settings: Settings,
    pub opted_out: bool,
    pub generation: u64,
    #[serde(default)]
    pub revisions: BTreeMap<i64, u64>,
    #[serde(default)]
    pub errors: BTreeMap<i64, String>,
}

impl Ledger {
    pub(super) fn connection_key(&self) -> Option<String> {
        self.repo.as_ref().map(|repo| hash(&(repo, &self.settings)))
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Connection {
    repo_id: Option<i64>,
    revision: Option<u64>,
    canonical_repo: Option<String>,
    #[serde(default)]
    retry_at: i64,
    #[serde(default)]
    attempts: u32,
    #[serde(default)]
    blocked: bool,
    error: Option<String>,
    credential_stamp: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct State {
    version: u32,
    #[serde(default)]
    pub ledgers: BTreeMap<PathBuf, Ledger>,
    #[serde(default)]
    connections: BTreeMap<String, Connection>,
}

fn location(routes: &Path) -> PathBuf {
    routes.with_file_name("github-links.yaml")
}

pub(super) fn acquire(routes: &Path) -> Result<std::fs::File, String> {
    super::lock(&location(routes))
}

pub(super) fn read(routes: &Path) -> Result<State, String> {
    let path = location(routes);
    let file = match std::fs::File::open(&path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(State {
                version: 1,
                ledgers: BTreeMap::new(),
                connections: BTreeMap::new(),
            });
        }
        Err(e) => return Err(format!("GitHub linking state: {e}")),
    };
    if file.metadata().map_err(|e| e.to_string())?.len() > MAX_SOURCE_BYTES {
        return Err("GitHub linking state exceeds 16 MiB".into());
    }
    let mut text = String::new();
    file.take(MAX_SOURCE_BYTES + 1)
        .read_to_string(&mut text)
        .map_err(|e| e.to_string())?;
    if text.len() as u64 > MAX_SOURCE_BYTES {
        return Err("GitHub linking state exceeds16MiB".into());
    }
    let state: State =
        serde_yaml_ng::from_str(&text).map_err(|e| format!("GitHub linking state: {e}"))?;
    if state.version != 1 {
        return Err("unsupported GitHub linking state version".into());
    }
    Ok(state)
}

pub(super) fn write(routes: &Path, state: &State) -> Result<(), String> {
    save(&location(routes), state)
}

thread_local! { static SUPPRESSED: Cell<bool> = const { Cell::new(false) }; }

fn without_discovery<T>(f: impl FnOnce() -> T) -> T {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            SUPPRESSED.set(self.0);
        }
    }
    let _restore = Restore(SUPPRESSED.replace(true));
    f()
}

pub(super) fn github_repo(cwd: &Path, ledger: &Path) -> Option<String> {
    let parent = ledger.parent()?;
    let dir = if cwd.starts_with(parent) { parent } else { cwd };
    // Do not let the normal identity TTL hide an origin change or addition.
    let identity = crate::repo_identity::identify(dir)?;
    match identity.segments.as_slice() {
        [host, owner, repo]
            if host == "github.com" && owner.len() + repo.len() < MAX_REPO_NAME_BYTES =>
        {
            Some(format!("{owner}/{repo}"))
        }
        _ => None,
    }
}

fn register(
    routes: &Path,
    ledger: &Path,
    checkout: &Path,
    repo: Option<String>,
    settings: &Settings,
    opted_out: Option<bool>,
) -> Result<(), String> {
    let _lock = acquire(routes)?;
    let mut state = read(routes)?;
    if let Some(old) = state.ledgers.get_mut(ledger)
        && old.repo == repo
        && &old.settings == settings
        && opted_out.is_none_or(|disabled| disabled == old.opted_out)
    {
        if old.checkout != checkout {
            old.checkout = checkout.into();
            write(routes, &state)?;
        }
        return Ok(());
    }
    if repo.is_none() && opted_out.is_none() && !state.ledgers.contains_key(ledger) {
        return Ok(());
    }
    if !state.ledgers.contains_key(ledger) && state.ledgers.len() >= MAX_LEDGERS {
        return Err("automatic GitHub ledger limit reached (1024)".into());
    }
    let old = state.ledgers.get(ledger);
    let disabled = opted_out.unwrap_or_else(|| old.is_some_and(|old| old.opted_out));
    let generation = old.map_or(Ok(1), |old| {
        old.generation
            .checked_add(1)
            .ok_or("GitHub linking generation exhausted")
    })?;
    let revisions = old
        .filter(|old| old.repo == repo && &old.settings == settings)
        .map(|old| old.revisions.clone())
        .unwrap_or_default();
    let source = Ledger {
        repo,
        checkout: checkout.into(),
        settings: settings.clone(),
        opted_out: disabled,
        generation,
        revisions,
        errors: BTreeMap::new(),
    };
    if let Some(key) = source.connection_key() {
        state.connections.entry(key).or_default();
    }
    state.ledgers.insert(ledger.into(), source);
    let used: BTreeSet<_> = state
        .ledgers
        .values()
        .filter_map(Ledger::connection_key)
        .collect();
    state.connections.retain(|key, _| used.contains(key));
    write(routes, &state)
}

/// Discovery remains a local operation. Only the supervised daemon connects.
pub fn discovered(cwd: &Path, ledger: &Path) {
    if SUPPRESSED.get() {
        return;
    }
    #[cfg(feature = "github-issues")]
    if let Some(settings) = crate::settings::current().map(|s| &s.github)
        && settings.auto_link
    {
        let result = ledger
            .canonicalize()
            .map_err(|e| e.to_string())
            .and_then(|ledger| {
                let cwd = cwd.canonicalize().map_err(|e| e.to_string())?;
                register(
                    &super::location(),
                    &ledger,
                    &cwd,
                    github_repo(&cwd, &ledger),
                    settings,
                    None,
                )
            });
        if let Err(error) = result {
            eprintln!("GitHub linking: {error}");
        }
    }
    #[cfg(not(feature = "github-issues"))]
    let _ = (cwd, ledger);
}

pub fn request(cwd: &str, op: &str) -> Result<String, String> {
    if !cfg!(feature = "github-issues") && op != "status" {
        return Err("GitHub linking is unavailable: build with github-issues".into());
    }
    let ledger = without_discovery(|| store::discover_anywhere_readonly(Path::new(cwd)))
        .ok_or("no ledger for GitHub linking")?
        .canonicalize()
        .map_err(|e| e.to_string())?;
    let settings = &crate::settings::current()
        .ok_or("GitHub linking requires process settings")?
        .github;
    let path = super::location();
    let cwd = Path::new(cwd).canonicalize().map_err(|e| e.to_string())?;
    match op {
        "enable" | "disable" => register(
            &path,
            &ledger,
            &cwd,
            github_repo(&cwd, &ledger),
            settings,
            Some(op == "disable"),
        )?,
        "retry" => {
            let _lock = acquire(&path)?;
            let mut state = read(&path)?;
            let source = state
                .ledgers
                .get(&ledger)
                .ok_or("no GitHub link discovered for this ledger")?;
            if let Some(key) = source.connection_key()
                && let Some(connection) = state.connections.get_mut(&key)
            {
                connection.blocked = false;
                connection.retry_at = 0;
            }
            write(&path, &state)?;
        }
        "status" => {
            if cfg!(feature = "github-issues") && settings.auto_link {
                register(
                    &path,
                    &ledger,
                    &cwd,
                    github_repo(&cwd, &ledger),
                    settings,
                    None,
                )?;
            }
        }
        _ => return Err("GitHub linking op must be status, enable, disable or retry".into()),
    }
    let state = read(&path)?;
    let source = state.ledgers.get(&ledger);
    let connection = source
        .and_then(|s| s.connection_key())
        .and_then(|key| state.connections.get(&key));
    let connection=connection.map(|c|json!({"repo_id":c.repo_id,"repo":c.canonical_repo,"revision":c.revision,"phase":if c.repo_id.is_some(){"connected"}else if c.blocked{"blocked"}else if c.error.is_some(){"retrying"}else{"queued"},"attempts":c.attempts,"retry_at":c.retry_at,"error":c.error}));
    serde_json::to_string_pretty(&json!({"ledger":ledger,"available":cfg!(feature="github-issues"),"automatic":cfg!(feature="github-issues") && settings.auto_link && source.is_none_or(|s| !s.opted_out),"repo":source.and_then(|s| s.repo.as_ref()),"connection":connection,"mirror_revisions":source.map(|s| &s.revisions),"mirror_errors":source.map(|s| &s.errors),"owner_nominated":read_document(&path)?.routes.contains_key(&ledger)})).map_err(|e| e.to_string())
}

#[cfg(feature = "github-issues")]
pub(super) fn subscriptions(
    routes: &Path,
) -> Result<Vec<(PathBuf, i64, super::source::Source)>, String> {
    if crate::settings::current().is_some_and(|settings| !settings.github.auto_link) {
        return Ok(Vec::new());
    }
    let state = read(routes)?;
    let mut wanted = Vec::new();
    for (ledger, source) in &state.ledgers {
        if source.opted_out || !source.settings.auto_link {
            continue;
        }
        let Some(key) = source.connection_key() else {
            continue;
        };
        let Some(repo) = state.connections.get(&key).and_then(|c| c.repo_id) else {
            continue;
        };
        wanted.push((
            ledger.clone(),
            repo,
            super::source::Source::Automatic {
                key,
                generation: source.generation,
                mirror: Mirror {
                    url: source.settings.issuepipe_url.clone(),
                    token_file: source.settings.token_file.clone(),
                    repo_ids: BTreeSet::from([repo]),
                    interval_secs: mirror_interval(),
                    long_poll: true,
                },
            },
        ));
    }
    Ok(wanted)
}

#[cfg(feature = "github-issues")]
pub(super) struct Connector {
    path: PathBuf,
    task: Option<(String, tokio::task::JoinHandle<()>)>,
}

#[cfg(feature = "github-issues")]
impl Connector {
    pub(super) fn new(path: PathBuf) -> Self {
        Self { path, task: None }
    }

    pub(super) async fn refresh(&mut self) -> Result<(), String> {
        if crate::settings::current().is_some_and(|s| !s.github.auto_link) {
            return Ok(());
        }
        let path = self.path.clone();
        let candidates = tokio::task::spawn_blocking(move || candidates(&path))
            .await
            .map_err(|_| "GitHub link preparation failed")??;
        if let Some((key, task)) = &self.task {
            if !task.is_finished() && candidates.iter().any(|(k, _, _)| k == key) {
                return Ok(());
            }
            task.abort();
            self.task = None;
        }
        if let Some((key, repo, settings)) = candidates.into_iter().next() {
            self.task = Some((
                key.clone(),
                tokio::spawn(connect(self.path.clone(), key, repo, settings)),
            ));
        }
        Ok(())
    }
}

#[cfg(feature = "github-issues")]
impl Drop for Connector {
    fn drop(&mut self) {
        if let Some((_, task)) = &self.task {
            task.abort();
        }
    }
}

#[cfg(feature = "github-issues")]
fn stamp(path: &Path) -> Option<String> {
    std::fs::metadata(path)
        .ok()
        .map(|m| format!("{:?}:{}", m.modified().ok(), m.len()))
}

#[cfg(feature = "github-issues")]
fn candidates(path: &Path) -> Result<Vec<(String, String, Settings)>, String> {
    let state = read(path)?;
    let now = chrono::Utc::now().timestamp();
    let mut wanted = BTreeMap::new();
    for source in state
        .ledgers
        .values()
        .filter(|s| !s.opted_out && s.settings.auto_link)
    {
        let Some(key) = source.connection_key() else {
            continue;
        };
        let existing = state.connections.get(&key);
        if existing.is_some_and(|c| c.repo_id.is_some()) {
            continue;
        }
        let rotated =
            existing.is_some_and(|c| c.credential_stamp != stamp(&source.settings.token_file));
        if !rotated && existing.is_some_and(|c| c.blocked || c.retry_at > now) {
            continue;
        }
        wanted.insert(
            key,
            (
                source.repo.clone().expect("connection has repo"),
                source.settings.clone(),
            ),
        );
    }
    Ok(wanted.into_iter().map(|(k, (r, s))| (k, r, s)).collect())
}

#[cfg(feature = "github-issues")]
#[derive(Deserialize)]
struct Connected {
    repo_id: i64,
    revision: u64,
    repo: String,
}

#[cfg(feature = "github-issues")]
async fn connect(path: PathBuf, key: String, repo: String, settings: Settings) {
    let credential_stamp = stamp(&settings.token_file);
    let token_path = settings.token_file.clone();
    let token = tokio::task::spawn_blocking(move || secure_text(&token_path))
        .await
        .unwrap_or_else(|_| Err("cannot read issuepipe credential".into()));
    let mut status = None;
    let result = async {
        settings.validate()?;
        let client=reqwest::Client::builder().no_proxy().connect_timeout(Duration::from_secs(NETWORK_SECONDS)).timeout(Duration::from_secs(CONNECT_SECONDS)).redirect(reqwest::redirect::Policy::none()).build().map_err(|_| "cannot create issuepipe connect client")?;
        let mut response=client.post(format!("{}/v1/connect",settings.issuepipe_url.trim_end_matches('/'))).bearer_auth(token?).json(&json!({"repo":repo})).send().await.map_err(|_| "issuepipe connect request failed; partial provider linking may require an idempotent retry")?;
        status=Some(response.status().as_u16());
        if !response.status().is_success() { return Err(format!("issuepipe connect HTTP {}",response.status().as_u16())); }
        let mut bytes=Vec::new();
        while let Some(chunk)=response.chunk().await.map_err(|_| "cannot read connect response")? {
            if bytes.len()+chunk.len()>4096 { return Err("connect response exceeds4KiB".into()); }
            bytes.extend_from_slice(&chunk);
        }
        let connected:Connected=serde_json::from_slice(&bytes).map_err(|_| "invalid issuepipe connect response")?;
        if connected.repo_id<=0 || connected.repo.split('/').count()!=2 { return Err("invalid connected repo identity".into()); }
        Ok::<_,String>(connected)
    }.await;
    let _ = tokio::task::spawn_blocking(move || -> Result<(), String> {
        let _lock = acquire(&path)?;
        let mut state = read(&path)?;
        let Some(connection) = state.connections.get_mut(&key) else {
            return Ok(());
        };
        connection.credential_stamp = credential_stamp;
        connection.attempts = connection.attempts.saturating_add(1);
        match result {
            Ok(connected) => {
                connection.repo_id = Some(connected.repo_id);
                connection.revision = Some(connected.revision);
                connection.canonical_repo = Some(connected.repo);
                connection.error = None;
                connection.blocked = false;
                connection.retry_at = 0;
            }
            Err(error) => {
                connection.error = Some(error);
                connection.blocked =
                    status.is_some_and(|s| matches!(s, 400 | 401 | 403 | 404 | 405));
                connection.retry_at = chrono::Utc::now().timestamp().saturating_add(
                    (RETRY_INITIAL_SECONDS
                        .saturating_mul(1_i64 << connection.attempts.saturating_sub(1).min(6)))
                    .min(RETRY_CAP_SECONDS),
                );
            }
        }
        write(&path, &state)
    })
    .await
    .map_err(|_| "GitHub linking persistence task failed")
    .and_then(|r| r.map_err(|_| "GitHub linking persistence failed"))
    .inspect_err(|e| eprintln!("{e}"));
}

#[cfg(all(test, feature = "github-issues"))]
mod tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, PathBuf, PathBuf, Settings) {
        let dir = tempfile::tempdir().unwrap();
        let routes = dir.path().join("state/routes.yaml");
        let ledger = dir.path().join("bullseye.yaml");
        std::fs::write(&ledger, include_str!("../../tests/fixtures/bullseye.yaml")).unwrap();
        let token = dir.path().join("token");
        std::fs::write(&token, "fake-token").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&token, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let settings = Settings {
            auto_link: true,
            issuepipe_url: "http://127.0.0.1:1".into(),
            token_file: token,
        };
        (dir, routes, ledger, settings)
    }

    #[test]
    fn registry_deduplicates_repo_and_preserves_opt_out_across_discovery() {
        let (dir, path, ledger, settings) = fixture();
        register(
            &path,
            &ledger,
            dir.path(),
            Some("owner/repo".into()),
            &settings,
            None,
        )
        .unwrap();
        let bytes = std::fs::read(location(&path)).unwrap();
        register(
            &path,
            &ledger,
            dir.path(),
            Some("owner/repo".into()),
            &settings,
            None,
        )
        .unwrap();
        assert_eq!(std::fs::read(location(&path)).unwrap(), bytes);
        let second = dir.path().join("another.yaml");
        register(
            &path,
            &second,
            dir.path(),
            Some("owner/repo".into()),
            &settings,
            None,
        )
        .unwrap();
        assert_eq!(read(&path).unwrap().connections.len(), 1);
        register(
            &path,
            &ledger,
            dir.path(),
            Some("owner/repo".into()),
            &settings,
            Some(true),
        )
        .unwrap();
        register(
            &path,
            &ledger,
            dir.path(),
            Some("owner/repo".into()),
            &settings,
            None,
        )
        .unwrap();
        assert!(read(&path).unwrap().ledgers[&ledger].opted_out);
        let mut state = read(&path).unwrap();
        state.connections.values_mut().next().unwrap().repo_id = Some(42);
        write(&path, &state).unwrap();
        let sources = subscriptions(&path).unwrap();
        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0].0, second);
    }

    #[test]
    fn origin_recognition_is_exact_and_handles_external_ledgers() {
        let (dir, _path, ledger, _settings) = fixture();
        for args in [
            vec!["init", "-q"],
            vec!["remote", "add", "origin", "git@github.com:Owner/Repo.git"],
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
        assert_eq!(
            github_repo(dir.path(), &ledger).as_deref(),
            Some("owner/repo")
        );
        assert_eq!(
            github_repo(dir.path(), &dir.path().join("outside/ledger.yaml")).as_deref(),
            Some("owner/repo")
        );
        assert!(
            std::process::Command::new("git")
                .args([
                    "remote",
                    "set-url",
                    "origin",
                    "https://github.com.evil.invalid/owner/repo"
                ])
                .current_dir(dir.path())
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(github_repo(dir.path(), &ledger).is_none());
    }

    #[cfg(feature = "github-issues")]
    async fn headers(stream: &mut tokio::net::TcpStream) -> String {
        use tokio::io::AsyncReadExt;
        let mut bytes = Vec::new();
        loop {
            let mut b = [0; 4096];
            let n = stream.read(&mut b).await.unwrap();
            assert!(n > 0);
            bytes.extend_from_slice(&b[..n]);
            assert!(bytes.len() < 8192);
            if let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                let text = String::from_utf8(bytes[..end].to_vec()).unwrap();
                let length = text
                    .lines()
                    .find_map(|line| {
                        line.split_once(':')
                            .filter(|(k, _)| k.eq_ignore_ascii_case("content-length"))
                            .map(|(_, v)| v.trim().parse::<usize>().unwrap())
                    })
                    .unwrap_or(0);
                if bytes.len() >= end + 4 + length {
                    return String::from_utf8(bytes).unwrap();
                }
            }
        }
    }

    #[cfg(feature = "github-issues")]
    #[tokio::test]
    async fn successful_connect_waits_for_backfill_and_never_reconnects_on_refresh() {
        use tokio::io::AsyncWriteExt;
        let (dir, path, ledger, mut settings) = fixture();
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        settings.issuepipe_url = format!("http://{}", server.local_addr().unwrap());
        register(
            &path,
            &ledger,
            dir.path(),
            Some("owner/repo".into()),
            &settings,
            None,
        )
        .unwrap();
        let mut connector = Connector::new(path.clone());
        connector.refresh().await.unwrap();
        let (mut stream, _) = tokio::time::timeout(Duration::from_secs(5), server.accept())
            .await
            .unwrap()
            .unwrap();
        let request = headers(&mut stream).await;
        assert!(request.starts_with("POST /v1/connect HTTP/"));
        assert!(
            request
                .to_ascii_lowercase()
                .contains("authorization: bearer fake-token")
        );
        assert!(request.contains(r#"{"repo":"owner/repo"}"#));
        assert!(subscriptions(&path).unwrap().is_empty()); // Backfill still held.
        let body = r#"{"repo_id":42,"repo":"Owner/Repo","revision":17,"hook":"updated","duplicates_removed":0}"#;
        stream
            .write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        (&mut connector.task.as_mut().unwrap().1).await.unwrap();
        assert_eq!(subscriptions(&path).unwrap().len(), 1);
        assert_eq!(
            read(&path)
                .unwrap()
                .connections
                .values()
                .next()
                .unwrap()
                .revision,
            Some(17)
        );
        drop(connector);
        let mut restarted = Connector::new(path.clone());
        restarted.refresh().await.unwrap();
        assert!(restarted.task.is_none());
        assert_eq!(
            read(&path)
                .unwrap()
                .connections
                .values()
                .next()
                .unwrap()
                .attempts,
            1
        );
    }

    #[cfg(feature = "github-issues")]
    #[tokio::test]
    async fn opt_out_aborts_held_connect_and_permanent_errors_wait_for_rotation() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (dir, path, ledger, mut settings) = fixture();
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        settings.issuepipe_url = format!("http://{}", server.local_addr().unwrap());
        register(
            &path,
            &ledger,
            dir.path(),
            Some("owner/repo".into()),
            &settings,
            None,
        )
        .unwrap();
        let mut connector = Connector::new(path.clone());
        connector.refresh().await.unwrap();
        let (mut stream, _) = server.accept().await.unwrap();
        headers(&mut stream).await;
        register(
            &path,
            &ledger,
            dir.path(),
            Some("owner/repo".into()),
            &settings,
            Some(true),
        )
        .unwrap();
        connector.refresh().await.unwrap();
        let mut byte = [0];
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(2), stream.read(&mut byte))
                .await
                .unwrap()
                .unwrap(),
            0
        );
        assert!(subscriptions(&path).unwrap().is_empty());
        register(
            &path,
            &ledger,
            dir.path(),
            Some("owner/repo".into()),
            &settings,
            Some(false),
        )
        .unwrap();
        connector.refresh().await.unwrap();
        let (mut stream, _) = server.accept().await.unwrap();
        headers(&mut stream).await;
        stream.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 12\r\nConnection: close\r\n\r\nsecret-error").await.unwrap();
        (&mut connector.task.as_mut().unwrap().1).await.unwrap();
        assert!(candidates(&path).unwrap().is_empty());
        let state = read(&path).unwrap();
        let result = state.connections.values().next().unwrap();
        assert!(result.blocked);
        assert_eq!(result.error.as_deref(), Some("issuepipe connect HTTP 403"));
        std::fs::write(&settings.token_file, "new-fake-token").unwrap();
        assert_eq!(candidates(&path).unwrap().len(), 1);
    }

    #[tokio::test]
    async fn manual_mirror_wins_and_keeps_following_when_automatic_linking_is_disabled() {
        use tokio::io::AsyncWriteExt;
        let (dir, path, ledger, settings) = fixture();
        register(
            &path,
            &ledger,
            dir.path(),
            Some("owner/repo".into()),
            &settings,
            None,
        )
        .unwrap();
        let mut state = read(&path).unwrap();
        state.connections.values_mut().next().unwrap().repo_id = Some(42);
        write(&path, &state).unwrap();
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let file = load_ledger(&ledger).unwrap();
        let mut owner = super::super::tests::watch(&file).config;
        owner.mirror = Some(Mirror {
            url: format!("http://{}", server.local_addr().unwrap()),
            token_file: settings.token_file.clone(),
            repo_ids: BTreeSet::from([42]),
            interval_secs: 60,
            long_poll: true,
        });
        let _lock = super::super::lock(&path).unwrap();
        let mut routes = read_document(&path).unwrap();
        routes.routes.insert(
            ledger.clone(),
            Watch {
                config: owner,
                observation: Observation::default(),
            },
        );
        save(&path, &routes).unwrap();
        drop(_lock);
        let mut workers = super::super::source::Workers::new(
            path.clone(),
            std::sync::Arc::new(tokio::sync::Notify::new()),
        );
        workers.refresh().await.unwrap();
        for revision in 0..=1 {
            let (mut stream, _) = tokio::time::timeout(Duration::from_secs(5), server.accept())
                .await
                .unwrap()
                .unwrap();
            let request = headers(&mut stream).await;
            assert!(request.starts_with("GET /v1/repos/42/issues"));
            if revision == 1 {
                assert!(request.contains("wait_after=0"));
                register(
                    &path,
                    &ledger,
                    dir.path(),
                    Some("owner/repo".into()),
                    &settings,
                    Some(true),
                )
                .unwrap();
                workers.refresh().await.unwrap();
            }
            let body = format!(r#"{{"repo_id":42,"revision":{revision},"issues":[]}}"#);
            stream
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
        }
        let (mut stream, _) = tokio::time::timeout(Duration::from_secs(5), server.accept())
            .await
            .unwrap()
            .unwrap();
        assert!(headers(&mut stream).await.contains("wait_after=1"));
        assert_eq!(
            read_document(&path).unwrap().routes[&ledger]
                .observation
                .mirror_revisions[&42],
            1
        );
        assert!(read(&path).unwrap().ledgers[&ledger].revisions.is_empty());
        drop(workers);
    }
}
