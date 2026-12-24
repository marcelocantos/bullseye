// Copyright 2026 Marcelo Cantos
// SPDX-License-Identifier: Apache-2.0

//! Advertising the T3 panel endpoint for T3 Code's plugin discovery.
//!
//! While the endpoint is enabled ([`crate::t3_plugin`]), the daemon writes
//! one small JSON manifest into T3 Code's per-user plugin directory so a
//! T3 environment on the same machine can offer to enable the panel.
//! Nothing here trusts or executes anything: the manifest is a pointer to
//! a loopback URL, and T3 asks its user before it connects.
//!
//! **Location.** `$XDG_DATA_HOME/t3code/plugins/` when `XDG_DATA_HOME` is
//! set to an absolute path, else `$HOME/.local/share/t3code/plugins/` (a
//! relative `XDG_DATA_HOME` is ignored, as the XDG specification says).
//! The file is `github.com+marcelocantos+bullseye.json`: the identity
//! with `/` written as `+` (which never occurs inside an identity
//! segment, so the name decodes exactly). There is no instance suffix
//! (T3 accepts an optional `+<instance>`; Bullseye does not use one), so
//! the file is a single slot: the port appears only in `baseUrl`, and
//! the latest daemon to publish wins. T3 ignores a manifest whose name
//! does not match its `id`.
//!
//! **Contract (protocol 1).** Exactly this object, compact JSON:
//!
//! ```json
//! {"protocol":1,"id":"github.com/marcelocantos/bullseye","name":"Bullseye",
//!  "connection":{"kind":"server","baseUrl":"http://127.0.0.1:18743/plugins/t3"}}
//! ```
//!
//! `baseUrl` is the endpoint's own URL. A plain `GET` of it (no
//! `Upgrade`) returns
//! `{"protocol":1,"id":"github.com/marcelocantos/bullseye","name":"Bullseye"}`
//! and is how T3 checks, without sending any workspace or thread, that a
//! compatible service is really there. A `GET` that upgrades is the panel
//! WebSocket.
//!
//! **Identity.** The `baseUrl` must use an IP literal (T3 refuses
//! `localhost`), so a daemon listening on a hostname does not advertise.
//! The manifest also carries a `secret` (32 random bytes,
//! base64url, fresh per process; the file is 0600). When T3's probe has an
//! `X-T3-Nonce` header the answer adds a `proof` HMAC, and the panel
//! socket answers T3's first `hello` frame with `hello-ack` (see
//! [`plugin_proof`]). Without that proof T3 refuses this plugin's posts.
//!
//! **Lifecycle.** The manifest appears only once this process owns the
//! listener (proved by an instance header on its own probe, so a daemon
//! that lost the bind race never advertises or deletes another's file),
//! is written atomically (temp file in the same directory, then rename),
//! and is removed on SIGINT/SIGTERM and on normal return — but only if it
//! is still the very file this process renamed into place (device, inode,
//! mtime) with the contents it wrote, so a newer daemon's advertisement,
//! even one for the same endpoint, survives an older daemon's exit. A
//! killed daemon leaves a stale file; T3 discards manifests whose service
//! does not answer the probe.

use std::fs;
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::t3_plugin::{PATH, PLUGIN_ID};

/// Display name advertised to T3.
pub const PLUGIN_NAME: &str = "Bullseye";
/// Response header proving which process answered a probe.
pub const INSTANCE_HEADER: &str = "x-bullseye-instance";

const MANIFEST_PROTOCOL: u64 = 1;
const READY_TIMEOUT: Duration = Duration::from_secs(30);
const READY_POLL: Duration = Duration::from_millis(50);
const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_PROBE_BYTES: usize = 16 * 1024;

/// Prefix of every proof message; versioned with T3's protocol.
const PROOF_PREFIX: &str = "t3code-plugin-proof-v2";
const SHA256_BLOCK: usize = 64;

/// A fresh manifest secret: 32 random bytes, base64url without padding
/// (43 characters, inside the 32 to 256 T3 accepts).
pub fn new_secret() -> std::io::Result<String> {
    use base64::Engine;
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| std::io::Error::other(e.to_string()))?;
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes))
}

/// HMAC-SHA256 (RFC 2104) built on `sha2`, which is already a dependency.
fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    let mut block = [0u8; SHA256_BLOCK];
    if key.len() > SHA256_BLOCK {
        block[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha256::new();
    inner.update(block.map(|b| b ^ 0x36));
    inner.update(message);
    let mut outer = Sha256::new();
    outer.update(block.map(|b| b ^ 0x5c));
    outer.update(inner.finalize());
    outer.finalize().into()
}

/// What T3 expects to see to believe this process wrote its manifest:
/// lowercase hex HMAC-SHA256 keyed by the secret over
/// `t3code-plugin-proof-v2\n<context>\n<id>\n<baseUrl>\n<nonce>`.
/// `context` is `probe` for the HTTP probe and `ws` for the panel socket;
/// `base_url` is the exact `baseUrl` string in the manifest.
pub fn plugin_proof(secret: &str, context: &str, id: &str, base_url: &str, nonce: &str) -> String {
    let message = format!("{PROOF_PREFIX}\n{context}\n{id}\n{base_url}\n{nonce}");
    hmac_sha256(secret.as_bytes(), message.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// This process's manifest secret, generated on first use. It lives only
/// in memory and in the 0600 manifest. `None` if the system cannot
/// supply randomness, in which case nothing is advertised.
pub fn process_secret() -> Option<&'static str> {
    static SECRET: OnceLock<Option<String>> = OnceLock::new();
    SECRET
        .get_or_init(|| match new_secret() {
            Ok(secret) => Some(secret),
            Err(e) => {
                eprintln!("bullseye: cannot generate a T3 plugin secret ({e}); not advertising");
                None
            }
        })
        .as_deref()
}

/// Random per-process token; not a secret, only a way to tell this
/// process's listener from another daemon's on the same port.
pub fn instance_token() -> &'static str {
    static TOKEN: OnceLock<String> = OnceLock::new();
    TOKEN.get_or_init(|| {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        let digest = Sha256::digest(format!("{}:{nanos}:{:p}", std::process::id(), &TOKEN));
        digest[..8].iter().map(|b| format!("{b:02x}")).collect()
    })
}

/// T3 Code's plugin directory for the given environment, if one can be
/// determined.
pub fn manifest_dir(xdg_data_home: Option<&str>, home: Option<&str>) -> Option<PathBuf> {
    let base = match xdg_data_home {
        Some(dir) if Path::new(dir).is_absolute() => PathBuf::from(dir),
        _ => match home {
            Some(home) if !home.is_empty() => Path::new(home).join(".local/share"),
            _ => return None,
        },
    };
    Some(base.join("t3code").join("plugins"))
}

fn manifest_dir_from_env() -> Option<PathBuf> {
    manifest_dir(
        std::env::var("XDG_DATA_HOME").ok().as_deref(),
        std::env::var("HOME").ok().as_deref(),
    )
}

/// The manifest file name: the identity with `/` encoded as `+`. T3 also
/// accepts a trailing `+<instance>`; Bullseye does not use one, so the
/// file is a single slot and the latest publisher wins.
pub fn manifest_file_name() -> String {
    format!("{}.json", PLUGIN_ID.replace('/', "+"))
}

/// The `baseUrl` this daemon advertises, and the string every proof is
/// bound to. T3 refuses a hostname such as `localhost` and connects only to
/// `127.0.0.1` and `[::1]`, so only those two yield one. The proof is good
/// only for the address T3 dialled, and the manifest must name the address
/// the listener is bound to: advertising any other address (`127.0.0.2`,
/// `0.0.0.0`, a LAN address) would name one T3 will not dial, or one another
/// local process could bind and relay proofs through.
pub fn base_url(host: &str, port: u16) -> Option<String> {
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    let authority = match bare.parse::<IpAddr>().ok()? {
        IpAddr::V4(ip) if ip == Ipv4Addr::LOCALHOST => format!("{ip}:{port}"),
        IpAddr::V6(ip) if ip == Ipv6Addr::LOCALHOST => format!("[{ip}]:{port}"),
        _ => return None,
    };
    Some(format!("http://{authority}{PATH}"))
}

static BASE_URL: OnceLock<String> = OnceLock::new();

/// Record the `baseUrl` this process advertises, for the probe and the
/// socket's hello to bind their proofs to. The first call wins.
pub fn set_advertised_base_url(url: &str) {
    let _ = BASE_URL.set(url.to_string());
}

/// The advertised `baseUrl`, once there is one.
pub fn advertised_base_url() -> Option<&'static str> {
    BASE_URL.get().map(String::as_str)
}

/// The manifest text for a daemon whose endpoint is `base_url` (from
/// [`base_url`]), carrying `secret` so T3 can tell this process from an
/// impostor on the port.
pub fn manifest_contents(base_url: &str, secret: &str) -> String {
    // Written by hand so the keys keep the documented order.
    let base_url = json!(base_url);
    format!(
        "{{\"protocol\":{MANIFEST_PROTOCOL},\"id\":\"{PLUGIN_ID}\",\"name\":\"{PLUGIN_NAME}\",\
         \"connection\":{{\"kind\":\"server\",\"baseUrl\":{base_url}}},\
         \"secret\":{secret}}}\n",
        secret = json!(secret),
    )
}

/// The body a probe of [`PATH`] returns. `scopes` names the panel
/// scopes served (🎯T116); T3 treats its absence as thread only. `proof`
/// is [`plugin_proof`] for context `probe`, present when T3 sent a nonce.
pub fn probe_body(proof: Option<&str>) -> String {
    let proof = proof.map_or(String::new(), |p| format!(",\"proof\":\"{p}\""));
    format!(
        "{{\"protocol\":{MANIFEST_PROTOCOL},\"id\":\"{PLUGIN_ID}\",\"name\":\"{PLUGIN_NAME}\",\
         \"scopes\":[\"thread\",\"environment\",\"links\",\"completions\",\"post\"],\
         \"links\":[{{\"id\":\"target\",\"prefix\":\"bullseye://\",\"click\":\"card\"}}],\
         \"completions\":[{{\"id\":\"target\",\"trigger\":\"@\",\"label\":\"Targets\",\
         \"prefix\":\"target\",\"match\":\"^(🎯)?[Tt]\\\\d[\\\\d.]*$\"}}]{proof}}}"
    )
}

/// One daemon's advertisement.
pub struct Advertisement {
    path: PathBuf,
    base_url: String,
    contents: String,
    /// Identity of the file this process renamed into place; `None` until
    /// published. Contents alone cannot prove ownership: a restarted daemon
    /// on the same endpoint writes identical bytes.
    published: Option<FileIdentity>,
}

/// Device, inode and modification time. A successor's publish is a new
/// temp file renamed over ours, so it differs in at least one of them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct FileIdentity {
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
    #[cfg(unix)]
    mtime: (i64, i64),
}

impl FileIdentity {
    fn of(meta: &fs::Metadata) -> FileIdentity {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            FileIdentity {
                dev: meta.dev(),
                ino: meta.ino(),
                mtime: (meta.mtime(), meta.mtime_nsec()),
            }
        }
        #[cfg(not(unix))]
        {
            let _ = meta;
            FileIdentity {}
        }
    }
}

impl Advertisement {
    /// `None` when no data directory can be determined or the port is
    /// not a concrete one (port 0 cannot be advertised: the listener's
    /// real port is not observable).
    pub fn new(host: &str, port: u16) -> Option<Advertisement> {
        if port == 0 {
            return None;
        }
        let Some(url) = base_url(host, port) else {
            eprintln!(
                "bullseye: T3 Code connects only to 127.0.0.1 and [::1], so a listener on {host} is not advertised"
            );
            return None;
        };
        let dir = manifest_dir_from_env()?;
        Some(Advertisement::in_dir(&dir, &url, process_secret()?))
    }

    fn in_dir(dir: &Path, base_url: &str, secret: &str) -> Advertisement {
        Advertisement {
            path: dir.join(manifest_file_name()),
            base_url: base_url.to_string(),
            contents: manifest_contents(base_url, secret),
            published: None,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Write the manifest atomically. Readers see the old file or the
    /// whole new one, never a partial write.
    pub fn publish(&mut self) -> std::io::Result<()> {
        let dir = self.path.parent().expect("manifest has a parent");
        create_private_dir(dir)?;
        check_plugin_dir(dir)?;
        let name = self.path.file_name().expect("manifest has a name");
        let temp = dir.join(format!(
            ".{}.{}.tmp",
            name.to_string_lossy(),
            std::process::id()
        ));
        // The temp file's identity survives the rename.
        let result = write_private(&temp, self.contents.as_bytes())
            .and_then(|()| fs::metadata(&temp))
            .and_then(|meta| {
                fs::rename(&temp, &self.path)?;
                Ok(FileIdentity::of(&meta))
            });
        match result {
            Ok(identity) => {
                self.published = Some(identity);
                // Proofs are answered only now that this process's manifest
                // has replaced whatever a crashed run left, so T3 never sees
                // this secret's proof against the old file's secret.
                set_advertised_base_url(&self.base_url);
                Ok(())
            }
            Err(e) => {
                let _ = fs::remove_file(&temp);
                Err(e)
            }
        }
    }

    /// Remove the manifest if it is still the file this process wrote:
    /// same identity and same contents. A newer daemon's publish replaces
    /// the file, so an earlier daemon's shutdown leaves it alone.
    pub fn withdraw(&mut self) {
        let Some(identity) = self.published.take() else {
            return;
        };
        let ours = fs::metadata(&self.path).is_ok_and(|meta| FileIdentity::of(&meta) == identity)
            && fs::read_to_string(&self.path).is_ok_and(|now| now == self.contents);
        if ours {
            let _ = fs::remove_file(&self.path);
        }
    }
}

impl Drop for Advertisement {
    fn drop(&mut self) {
        self.withdraw();
    }
}

/// Refuse a plugin directory T3 Code would ignore, or one that could send
/// the secret elsewhere, before anything is written: a symlink in its place,
/// a directory other users can write (they could plant a manifest in it), or
/// one another user owns. The reason becomes the log line.
fn check_plugin_dir(dir: &Path) -> std::io::Result<()> {
    let refuse = |why: String| {
        Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            why,
        ))
    };
    let meta = fs::symlink_metadata(dir)?;
    if !meta.is_dir() {
        return refuse(format!(
            "{} is not a plain directory (a symlink or a file), so T3 Code ignores it",
            dir.display()
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let mode = meta.permissions().mode() & 0o777;
        if mode & 0o022 != 0 {
            return refuse(format!(
                "{} is writable by other users (mode {mode:o}), so T3 Code ignores it; chmod go-w it",
                dir.display()
            ));
        }
        // SAFETY: geteuid has no arguments and cannot fail.
        let me = unsafe { libc::geteuid() };
        if meta.uid() != me {
            return refuse(format!(
                "{} is owned by uid {}, not this user (uid {me}), so T3 Code ignores it",
                dir.display(),
                meta.uid()
            ));
        }
    }
    Ok(())
}

fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
    }
    #[cfg(not(unix))]
    {
        fs::create_dir_all(dir)
    }
}

/// Write `bytes` to a new file at `path`, readable by its owner only. The
/// file is created exclusively (`O_CREAT | O_EXCL`), which also refuses a
/// symlink at `path`, so a planted link cannot redirect the secret. A
/// leftover from an earlier run is removed first (removing a symlink
/// removes the link, not its target); if something reappears in between,
/// the create fails.
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    #[cfg(unix)]
    {
        // The create mode is filtered by the umask; apply 0600 outright.
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    file.write_all(bytes)?;
    file.sync_all()
}

/// T3's nonces are 32 hex characters; accept non-empty, bounded, lowercase
/// hex and nothing else.
pub fn usable_nonce(nonce: &str) -> bool {
    const MAX_NONCE_BYTES: usize = 128;
    !nonce.is_empty()
        && nonce.len() <= MAX_NONCE_BYTES
        && nonce
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Probe our own endpoint until it answers, and report whether the
/// answer carries this process's instance header.
async fn answered_by_us(host: &str, port: u16) -> Option<bool> {
    let connect = TcpStream::connect((host.trim_matches(|c| c == '[' || c == ']'), port));
    let mut stream = tokio::time::timeout(PROBE_TIMEOUT, connect)
        .await
        .ok()?
        .ok()?;
    let request = format!(
        "GET {PATH} HTTP/1.1\r\nHost: {host}:{port}\r\nConnection: close\r\nAccept: application/json\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).await.ok()?;
    let mut buf = Vec::new();
    let read = async {
        let mut chunk = [0u8; 2048];
        while buf.len() < MAX_PROBE_BYTES {
            match stream.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
            }
        }
    };
    let _ = tokio::time::timeout(PROBE_TIMEOUT, read).await;
    let text = String::from_utf8_lossy(&buf).to_ascii_lowercase();
    let wanted = format!("{INSTANCE_HEADER}: {}", instance_token());
    Some(text.lines().any(|line| line.trim_end() == wanted))
}

/// Advertise once this process owns the listener at `host:port`, and
/// withdraw on SIGINT/SIGTERM. Runs until a signal arrives; the caller
/// also drops the returned guard on normal return.
///
/// Returns immediately with `None` when the daemon cannot advertise
/// (no data directory, ephemeral port). Failures to write are logged,
/// never fatal: the endpoint keeps working for a manually configured T3.
pub fn spawn_advertiser(
    host: &str,
    port: u16,
) -> Option<std::sync::Arc<std::sync::Mutex<Advertisement>>> {
    let Some(ad) = Advertisement::new(host, port) else {
        eprintln!(
            "bullseye: T3 panel endpoint is not advertised (no data directory or ephemeral port)"
        );
        return None;
    };
    let ad = std::sync::Arc::new(std::sync::Mutex::new(ad));
    let task_ad = std::sync::Arc::clone(&ad);
    let host = host.to_string();
    tokio::spawn(async move {
        let deadline = tokio::time::Instant::now() + READY_TIMEOUT;
        loop {
            match answered_by_us(&host, port).await {
                Some(true) => break,
                // Something else owns the port (or the probe was refused
                // outright): never advertise it.
                Some(false) => return,
                None if tokio::time::Instant::now() >= deadline => return,
                None => tokio::time::sleep(READY_POLL).await,
            }
        }
        let mut ad = task_ad.lock().unwrap_or_else(|e| e.into_inner());
        match ad.publish() {
            Ok(()) => eprintln!("bullseye: advertised T3 panel at {}", ad.path().display()),
            Err(e) => eprintln!("bullseye: could not advertise T3 panel ({e})"),
        }
    });
    let signal_ad = std::sync::Arc::clone(&ad);
    tokio::spawn(async move {
        wait_for_termination().await;
        signal_ad
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .withdraw();
    });
    Some(ad)
}

async fn wait_for_termination() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut term) => {
                term.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directory_prefers_absolute_xdg_and_falls_back_to_home() {
        assert_eq!(
            manifest_dir(Some("/data"), Some("/home/u")),
            Some(PathBuf::from("/data/t3code/plugins"))
        );
        // A relative XDG_DATA_HOME is invalid and ignored.
        assert_eq!(
            manifest_dir(Some("relative"), Some("/home/u")),
            Some(PathBuf::from("/home/u/.local/share/t3code/plugins"))
        );
        assert_eq!(
            manifest_dir(Some(""), Some("/home/u")),
            Some(PathBuf::from("/home/u/.local/share/t3code/plugins"))
        );
        assert_eq!(manifest_dir(None, None), None);
        assert_eq!(manifest_dir(None, Some("")), None);
    }

    #[test]
    fn file_name_encodes_the_identity_only() {
        assert_eq!(
            manifest_file_name(),
            "github.com+marcelocantos+bullseye.json"
        );
    }

    #[test]
    fn a_restarted_daemon_on_the_same_endpoint_is_not_removed_by_its_predecessor() {
        let dir = std::env::temp_dir().join(format!("bullseye-t3-ad-{}", instance_token()));
        let mut old = Advertisement::in_dir(&dir, URL, "s");
        let mut new = Advertisement::in_dir(&dir, URL, "s");
        old.publish().expect("old publishes");
        new.publish().expect("new publishes");
        // Byte-identical contents: only ownership tells the two apart.
        old.withdraw();
        assert!(
            old.path().exists(),
            "predecessor removed its successor's file"
        );
        new.withdraw();
        assert!(!new.path().exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn manifest_has_the_agreed_shape() {
        assert_eq!(
            manifest_contents(URL, "sec"),
            "{\"protocol\":1,\"id\":\"github.com/marcelocantos/bullseye\",\"name\":\"Bullseye\",\"connection\":{\"kind\":\"server\",\"baseUrl\":\"http://127.0.0.1:18743/plugins/t3\"},\"secret\":\"sec\"}\n"
        );
        assert_eq!(
            base_url("[::1]", 9).as_deref(),
            Some("http://[::1]:9/plugins/t3")
        );
        assert_eq!(
            base_url("127.0.0.1", 9).as_deref(),
            Some("http://127.0.0.1:9/plugins/t3")
        );
        // T3 refuses hostnames, so none is ever advertised.
        assert_eq!(base_url("LocalHost", 9), None);
        assert_eq!(base_url("example.com", 9), None);
    }

    const URL: &str = "http://127.0.0.1:18743/plugins/t3";

    // T3's published test vector (docs/operations/panel-plugins.md,
    // "Proving identity", in the T3 Code repo).
    const VECTOR_URL: &str = "http://127.0.0.1:49152/plugins/t3";
    const VECTOR_SECRET: &str = "t3code-test-vector-secret-0123456789abcdef";
    const VECTOR_ID: &str = "github.com/example/example";
    const VECTOR_NONCE: &str = "00112233445566778899aabbccddeeff";

    #[test]
    fn proofs_match_t3s_published_vector() {
        assert_eq!(
            plugin_proof(VECTOR_SECRET, "probe", VECTOR_ID, VECTOR_URL, VECTOR_NONCE),
            "7b0598f367d35fadc25c5981790b2f08e694dd9ead7d96835707448dc574f627"
        );
        assert_eq!(
            plugin_proof(VECTOR_SECRET, "ws", VECTOR_ID, VECTOR_URL, VECTOR_NONCE),
            "befdf9c1832237598f0e58883c735ac32f3d7a007ce396703dc704fad011c78a"
        );
    }

    #[test]
    fn hmac_handles_keys_longer_than_a_block() {
        // RFC 4231 test case 6: 131-byte key.
        let key = [0xaau8; 131];
        let mac = hmac_sha256(
            &key,
            b"Test Using Larger Than Block-Size Key - Hash Key First",
        );
        let hex: String = mac.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            hex,
            "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
        );
    }

    #[test]
    fn secrets_are_long_random_and_url_safe() {
        let (a, b) = (new_secret().unwrap(), new_secret().unwrap());
        assert_ne!(a, b);
        assert_eq!(a.len(), 43);
        assert!(
            a.bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
        );
    }

    #[cfg(unix)]
    #[test]
    fn published_manifest_is_private_and_holds_the_secret() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("bullseye-t3-sec-{}", instance_token()));
        let mut ad = Advertisement::in_dir(&dir, URL, VECTOR_SECRET);
        ad.publish().unwrap();
        let mode = fs::metadata(ad.path()).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let manifest: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(ad.path()).unwrap()).unwrap();
        assert_eq!(manifest["secret"], VECTOR_SECRET);
        ad.withdraw();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn probe_body_carries_the_proof_only_when_given() {
        let with: serde_json::Value = serde_json::from_str(&probe_body(Some("abc"))).unwrap();
        assert_eq!(with["proof"], "abc");
        let without: serde_json::Value = serde_json::from_str(&probe_body(None)).unwrap();
        assert!(without.get("proof").is_none());
    }

    #[test]
    fn nonce_must_be_bounded_lowercase_hex() {
        assert!(usable_nonce(VECTOR_NONCE));
        assert!(usable_nonce(&"a".repeat(128)));
        for bad in ["", "ABCDEF", "0011zz", "00 11", "00\n11"] {
            assert!(!usable_nonce(bad), "{bad:?}");
        }
        assert!(!usable_nonce(&"a".repeat(129)));
    }

    #[test]
    fn only_the_addresses_t3_connects_to_are_advertised() {
        for host in [
            "127.0.0.2",
            "0.0.0.0",
            "::",
            "[::]",
            "192.168.1.20",
            "10.0.0.1",
            "::ffff:10.0.0.1",
        ] {
            assert_eq!(base_url(host, 9), None, "{host}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn publish_never_writes_through_a_planted_link() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let root = std::env::temp_dir().join(format!("bullseye-t3-plant-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let dir = root.join("plugins");
        fs::create_dir_all(&dir).unwrap();
        let victim = root.join("victim");
        fs::write(&victim, "keep").unwrap();
        let mut ad = Advertisement::in_dir(&dir, URL, "s3cret");
        let name = ad
            .path()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        // Where publish puts its temp file.
        symlink(
            &victim,
            dir.join(format!(".{name}.{}.tmp", std::process::id())),
        )
        .unwrap();
        ad.publish().unwrap();
        assert_eq!(fs::read_to_string(&victim).unwrap(), "keep");
        let mode = fs::metadata(ad.path()).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert!(fs::read_to_string(ad.path()).unwrap().contains("s3cret"));
        drop(ad);
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn publish_refuses_a_directory_t3_would_ignore() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let root = std::env::temp_dir().join(format!("bullseye-t3-dir-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();

        // Others can write it: they could plant a manifest.
        let open = root.join("open");
        fs::create_dir(&open).unwrap();
        fs::set_permissions(&open, fs::Permissions::from_mode(0o777)).unwrap();
        let mut ad = Advertisement::in_dir(&open, URL, "s");
        let err = ad.publish().unwrap_err().to_string();
        assert!(err.contains("writable by other users"), "{err}");
        assert_eq!(fs::read_dir(&open).unwrap().count(), 0, "wrote anyway");

        // A link in its place could send the secret elsewhere.
        let elsewhere = root.join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        let linked = root.join("linked");
        symlink(&elsewhere, &linked).unwrap();
        let mut ad = Advertisement::in_dir(&linked, URL, "s");
        let err = ad.publish().unwrap_err().to_string();
        assert!(err.contains("not a plain directory"), "{err}");
        assert_eq!(
            fs::read_dir(&elsewhere).unwrap().count(),
            0,
            "wrote through the link"
        );

        // A private directory of ours is fine.
        let fine = root.join("fine");
        let mut ad = Advertisement::in_dir(&fine, URL, "s");
        ad.publish().unwrap();
        drop(ad);
        let _ = fs::remove_dir_all(&root);
    }
}
