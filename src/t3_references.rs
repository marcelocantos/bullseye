// Copyright 2026 Marcelo Cantos
// SPDX-License-Identifier: Apache-2.0

//! Target references for T3 Code's composer (🎯T212).
//!
//! T3 asks plugins with the `completions` scope for suggestions as the
//! user types `@T10` or `@target:…`. Bullseye answers with the thread
//! workspace's targets, each inserted as a link in its own scheme,
//! `bullseye://<ledger>#<id>`, which the `links` scope claims so the
//! reference shows the target's card while typing and after sending.
//!
//! A reference must stand on its own: card requests carry no thread or
//! workspace. A repo-keyed ledger is named by its remote identity
//! (`bullseye://github.com/acme/repo#T10`), so every clone resolves it;
//! any other ledger by the absolute directory holding it
//! (`bullseye:///work/repo#T10`).

use std::path::{Component, Path, PathBuf};

use chrono::NaiveDate;
use serde_json::{Value, json};

use crate::config::external_root;
use crate::schema::TargetsFile;
use crate::store::{self, REPO_KEYED_SUBDIR};
use crate::t3_panels;
use crate::t3_plugin::{MAX_ID_UNITS, clip, line};

/// The scheme Bullseye's references use; T3 gives it to the first plugin
/// that claims it.
pub const SCHEME: &str = "bullseye://";
/// The completion source Bullseye declares, and its `@target:` prefix.
pub const SOURCE_ID: &str = "target";
/// T3 contract: suggestions in one completion answer.
const MAX_ITEMS: usize = 20;
/// T3 contract: an item's `detail` length.
const MAX_DETAIL_UNITS: usize = 200;

/// The reference T3 inserts for target `id` of the ledger at `ledger`.
pub fn reference_url(ledger: &Path, id: &str) -> String {
    let dir = ledger.parent().unwrap_or(ledger);
    let keyed = external_root().join(REPO_KEYED_SUBDIR);
    match dir.strip_prefix(&keyed) {
        Ok(rest) if !rest.as_os_str().is_empty() => {
            format!("{SCHEME}{}#{id}", encode(&rest.to_string_lossy()))
        }
        _ => format!("{SCHEME}{}#{id}", encode(&dir.to_string_lossy())),
    }
}

/// Percent-encodes what would end or split a Markdown link destination.
fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '%' | '(' | ')' | '#' | '<' | '>' | '[' | ']' | '\\' => {
                out.push_str(&format!("%{:02X}", c as u32))
            }
            c if c.is_whitespace() || c.is_control() => {
                let mut buf = [0u8; 4];
                for byte in c.encode_utf8(&mut buf).bytes() {
                    out.push_str(&format!("%{byte:02X}"));
                }
            }
            c => out.push(c),
        }
    }
    out
}

fn decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = s.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// The ledger file and target a reference names. Only plain segments
/// are accepted, so a reference cannot walk out of the repo-keyed tree,
/// and only a file named `bullseye.yaml` is ever read.
pub fn resolve(url: &str) -> Result<(PathBuf, String), String> {
    let rest = url
        .strip_prefix(SCHEME)
        .ok_or("Not a Bullseye reference.")?;
    let (place, id) = rest
        .rsplit_once('#')
        .ok_or("The reference names no target.")?;
    if id.is_empty() || id.encode_utf16().count() > MAX_ID_UNITS {
        return Err("The reference names no target.".into());
    }
    let place = decode(place).ok_or("The reference is malformed.")?;
    let dir = if place.starts_with('/') {
        PathBuf::from(&place)
    } else {
        external_root().join(REPO_KEYED_SUBDIR).join(&place)
    };
    let plain = Path::new(&place).components().all(|c| {
        matches!(c, Component::Normal(_) | Component::RootDir) && !c.as_os_str().is_empty()
    });
    if !plain || place.is_empty() {
        return Err("The reference is malformed.".into());
    }
    let ledger = dir.join("bullseye.yaml");
    if !ledger.is_file() {
        return Err("That ledger is not on this machine.".into());
    }
    Ok((ledger, id.to_string()))
}

/// The card for a reference: the same details card as a panel row.
pub fn card(url: &str, today: NaiveDate) -> Result<Value, String> {
    let (ledger, id) = resolve(url)?;
    let file = store::load(&ledger).map_err(|e| format!("The ledger could not be read: {e}"))?;
    t3_panels::details_surface(&file, &id, today)
}

/// How well a target answers a query; lower ranks first, `None` misses.
fn rank(file: &TargetsFile, id: &str, query: &str) -> Option<(u8, bool)> {
    let target = &file.targets[id];
    let active = target.is_active();
    let id_lower = id.to_lowercase();
    if id_lower == query {
        return Some((0, active));
    }
    if id_lower.starts_with(query) {
        return Some((1, active));
    }
    // `@target:upgrade` searches names too; a bare `@T10` never gets here
    // with anything that is not an id.
    (query.len() >= 2 && target.name.to_lowercase().contains(query)).then_some((2, active))
}

/// Suggestions for `query` from the ledger of the workspace `cwd`: exact
/// and prefix id matches first, active targets before finished ones,
/// then name matches. An empty query lists the frontier's order.
pub fn completions(cwd: &Path, query: &str) -> Result<Vec<Value>, String> {
    let Some(ledger) = store::discover_anywhere_readonly(cwd) else {
        return Ok(Vec::new());
    };
    let file = store::load(&ledger).map_err(|e| format!("The ledger could not be read: {e}"))?;
    let query = query.trim().trim_start_matches('🎯').to_lowercase();
    let mut matches: Vec<(&str, (u8, bool))> = file
        .targets
        .keys()
        .filter_map(|id| {
            let found = if query.is_empty() {
                file.targets[id].is_active().then_some((1, true))
            } else {
                rank(&file, id, &query)
            };
            found.map(|r| (id.as_str(), r))
        })
        .collect();
    matches.sort_by(|(a, ra), (b, rb)| {
        ra.0.cmp(&rb.0)
            .then_with(|| (!ra.1).cmp(&!rb.1))
            .then_with(|| t3_panels::cmp_ids(a, b))
    });
    Ok(matches
        .into_iter()
        .take(MAX_ITEMS)
        .map(|(id, (score, _))| {
            let label = clip(&format!("🎯{id}"), MAX_ID_UNITS);
            json!({
                "id": clip(id, MAX_ID_UNITS),
                "label": label,
                "detail": line(&file.targets[id].name, MAX_DETAIL_UNITS),
                "exact": score == 0,
                "insert": {"link": {"url": reference_url(&ledger, id), "text": label}},
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_what_would_break_a_link() {
        assert_eq!(encode("/a b/(c)#d"), "/a%20b/%28c%29%23d");
        assert_eq!(decode("/a%20b/%28c%29%23d").as_deref(), Some("/a b/(c)#d"));
        assert_eq!(decode("%zz"), None);
    }

    #[test]
    fn refuses_references_that_leave_their_tree() {
        for url in [
            "bullseye://../../etc#T1",
            "bullseye://github.com/../x#T1",
            "bullseye:///tmp/../etc#T1",
            "bullseye://github.com/a/b",
            "bullseye://github.com/a/b#",
            "https://example.com/#T1",
        ] {
            assert!(resolve(url).is_err(), "{url}");
        }
    }
}
