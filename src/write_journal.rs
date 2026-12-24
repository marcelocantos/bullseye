// Copyright 2026 Marcelo Cantos
// SPDX-License-Identifier: Apache-2.0

//! Who changed which targets, kept outside the ledger (🎯T231).
//!
//! Every ledger write made through Bullseye's locked mutation paths appends
//! one entry: the content hash before and after, the targets whose stored
//! form changed, and the author from [`crate::actor`]. The entry is written
//! before the ledger itself changes. The observer reads the ledger without
//! the write lock, and one that saw the new ledger before its entry would
//! read the gap as an unknown author. The attention
//! observer compares two observations of a ledger by content hash; when the
//! journal holds an unbroken chain of entries from the earlier hash to the
//! later one, it knows exactly who touched each changed target.
//!
//! The chain is the safety property. A write that bypassed the journal (a
//! hand edit, `git checkout`, another tool) leaves a gap, and a gap means
//! "author unknown": every subscriber hears about the change. Attribution
//! can only ever remove a wake from the thread that caused it, never hide a
//! change from anyone else.
//!
//! Recording is best effort. A journal failure never fails the ledger write;
//! it only costs precision (the next observation sees a gap). Nothing is
//! recorded until the data directory has attention state: a write made
//! before the first subscription is not needed, because a new subscriber
//! starts from the ledger as it then is.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::schema::TargetsFile;
use crate::{config, store};

/// The journal is trimmed to its newer half once it passes this size.
const MAX_JOURNAL_BYTES: u64 = 512 * 1024;
/// Longest chain followed between two observations.
const MAX_CHAIN: usize = 4096;
/// Pseudo-target for ledger-level fields, as the observer names them.
pub const LEDGER_KEY: &str = "$ledger";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct Entry {
    before: Option<String>,
    after: String,
    actor: Option<String>,
    targets: Vec<String>,
    at: i64,
}

fn journal_path(ledger: &Path) -> PathBuf {
    let canonical = ledger
        .canonicalize()
        .unwrap_or_else(|_| ledger.to_path_buf());
    let key = format!(
        "{:x}",
        Sha256::digest(canonical.to_string_lossy().as_bytes())
    );
    config::external_root()
        .join("attention/writes")
        .join(format!("{key}.jsonl"))
}

/// Targets whose stored form differs, plus [`LEDGER_KEY`] for ledger-level
/// fields. `before == None` (no readable prior state) yields every target.
fn changed_targets(before: Option<&TargetsFile>, after: &TargetsFile) -> Vec<String> {
    let value = |file: &TargetsFile, id: &str| {
        file.targets
            .get(id)
            .map(|t| serde_json::to_value(t).unwrap_or_default())
    };
    let Some(before) = before else {
        let mut all: Vec<String> = after.targets.keys().cloned().collect();
        all.push(LEDGER_KEY.into());
        return all;
    };
    let ids: BTreeSet<&String> = before.targets.keys().chain(after.targets.keys()).collect();
    let mut changed: Vec<String> = ids
        .into_iter()
        .filter(|id| value(before, id) != value(after, id))
        .cloned()
        .collect();
    if before.release_surface != after.release_surface {
        changed.push(LEDGER_KEY.into());
    }
    changed
}

/// Record a completed write of `ledger` from `before` to `after`.
pub fn record(ledger: &Path, before: Option<&TargetsFile>, after: &TargetsFile) {
    // Only attention reads the journal; a data directory without attention
    // state gets no journal files (and tests that never configure attention
    // leave nothing behind).
    if !crate::attention::in_use() {
        return;
    }
    if let Err(error) = try_record(ledger, before, after) {
        eprintln!("bullseye: write journal: {error}");
    }
}

fn try_record(
    ledger: &Path,
    before: Option<&TargetsFile>,
    after: &TargetsFile,
) -> Result<(), String> {
    let entry = Entry {
        before: before.map(store::compute_content_hash),
        after: store::compute_content_hash(after),
        actor: crate::actor::current(),
        targets: changed_targets(before, after),
        at: chrono::Utc::now().timestamp(),
    };
    if entry.before.as_ref() == Some(&entry.after) {
        return Ok(());
    }
    let path = journal_path(ledger);
    let parent = path.parent().ok_or("journal has no parent")?;
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let _lock = store::acquire_lock_file(path.with_extension("lock")).map_err(|e| e.to_string())?;
    let mut line = serde_json::to_string(&entry).map_err(|e| e.to_string())?;
    line.push('\n');
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|e| e.to_string())?;
    file.write_all(line.as_bytes()).map_err(|e| e.to_string())?;
    if file.metadata().map_err(|e| e.to_string())?.len() > MAX_JOURNAL_BYTES {
        trim(&path)?;
    }
    Ok(())
}

/// Keep the newer half of the entries. Called with the journal lock held.
fn trim(path: &Path) -> Result<(), String> {
    let entries = read(path);
    let keep = &entries[entries.len() / 2..];
    let parent = path.parent().ok_or("journal has no parent")?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    for entry in keep {
        let line = serde_json::to_string(entry).map_err(|e| e.to_string())?;
        writeln!(tmp, "{line}").map_err(|e| e.to_string())?;
    }
    tmp.persist(path).map_err(|e| e.to_string())?;
    Ok(())
}

fn read(path: &Path) -> Vec<Entry> {
    let Ok(file) = std::fs::File::open(path) else {
        return Vec::new();
    };
    std::io::BufReader::new(file)
        .lines()
        .map_while(Result::ok)
        .filter_map(|line| serde_json::from_str(&line).ok())
        .collect()
}

/// Authors of each target changed between two content hashes of `ledger`,
/// or `None` when the journal cannot account for every write in between.
/// `None` in an author set means an unattributed Bullseye write.
pub fn authors(
    ledger: &Path,
    from: &str,
    to: &str,
) -> Option<BTreeMap<String, BTreeSet<Option<String>>>> {
    if from == to {
        return Some(BTreeMap::new());
    }
    let entries = read(&journal_path(ledger));
    let mut map: BTreeMap<String, BTreeSet<Option<String>>> = BTreeMap::new();
    let mut want = to.to_string();
    let mut end = entries.len();
    for _ in 0..MAX_CHAIN {
        // Writes are appended in the order they happened, under the ledger
        // lock, so the latest earlier entry ending at `want` is its writer.
        let index = entries[..end].iter().rposition(|e| e.after == want)?;
        let entry = &entries[index];
        for target in &entry.targets {
            map.entry(target.clone())
                .or_default()
                .insert(entry.actor.clone());
        }
        let before = entry.before.clone()?;
        if before == from {
            return Some(map);
        }
        want = before;
        end = index;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::Target;

    fn file_with(names: &[(&str, &str)]) -> TargetsFile {
        let mut file: TargetsFile = serde_yaml_ng::from_str("targets: {}\n").unwrap();
        for (id, name) in names {
            let target: Target = serde_yaml_ng::from_str(&format!(
                "name: {name}\nstatus: identified\nvalue: 0\ncost: 0\nacceptance: [a]\ndiscovered: 2026-12-01\n"
            ))
            .unwrap();
            file.targets.insert((*id).into(), target);
        }
        file
    }

    fn attention_in_use(root: &Path) {
        std::fs::create_dir_all(root.join("attention")).unwrap();
        std::fs::write(root.join("attention/routes.yaml"), "version: 1\n").unwrap();
    }

    #[test]
    fn nothing_is_recorded_without_attention_state() {
        let root = tempfile::tempdir().unwrap();
        config::set_external_root_override(Some(root.path().to_path_buf()));
        let ledger = root.path().join("bullseye.yaml");
        std::fs::write(&ledger, "").unwrap();
        record(&ledger, None, &file_with(&[("T1", "one")]));
        assert!(!root.path().join("attention").exists());
        config::set_external_root_override(None);
    }

    #[test]
    fn a_chain_attributes_each_target_to_its_writers() {
        let root = tempfile::tempdir().unwrap();
        config::set_external_root_override(Some(root.path().to_path_buf()));
        let ledger = root.path().join("bullseye.yaml");
        std::fs::write(&ledger, "").unwrap();
        attention_in_use(root.path());
        let a = file_with(&[("T1", "one")]);
        let b = file_with(&[("T1", "one"), ("T2", "two")]);
        let c = file_with(&[("T1", "uno"), ("T2", "two")]);
        crate::actor::run_as(Some("A".into()), || record(&ledger, Some(&a), &b));
        crate::actor::run_as(Some("B".into()), || record(&ledger, Some(&b), &c));
        let ha = store::compute_content_hash(&a);
        let hb = store::compute_content_hash(&b);
        let hc = store::compute_content_hash(&c);

        let all = authors(&ledger, &ha, &hc).expect("unbroken chain");
        assert_eq!(all["T2"], BTreeSet::from([Some("A".to_string())]));
        assert_eq!(all["T1"], BTreeSet::from([Some("B".to_string())]));
        assert_eq!(
            authors(&ledger, &hb, &hc)
                .unwrap()
                .keys()
                .collect::<Vec<_>>(),
            ["T1"]
        );
        // A state the journal never saw (a hand edit) breaks the chain.
        let hand = store::compute_content_hash(&file_with(&[("T9", "x")]));
        assert_eq!(authors(&ledger, &hand, &hc), None);
        assert_eq!(authors(&ledger, &ha, &hand), None);
        config::set_external_root_override(None);
    }

    #[test]
    fn unchanged_writes_are_not_recorded_and_trimming_keeps_recent_entries() {
        let root = tempfile::tempdir().unwrap();
        config::set_external_root_override(Some(root.path().to_path_buf()));
        let ledger = root.path().join("bullseye.yaml");
        std::fs::write(&ledger, "").unwrap();
        attention_in_use(root.path());
        let a = file_with(&[("T1", "one")]);
        record(&ledger, Some(&a), &a);
        assert!(read(&journal_path(&ledger)).is_empty());

        let mut previous = a.clone();
        for n in 0..3000 {
            let next = file_with(&[("T1", &format!("n{n}"))]);
            record(&ledger, Some(&previous), &next);
            previous = next;
        }
        let path = journal_path(&ledger);
        assert!(std::fs::metadata(&path).unwrap().len() <= MAX_JOURNAL_BYTES + 1024);
        let entries = read(&path);
        assert_eq!(
            entries.last().unwrap().after,
            store::compute_content_hash(&previous)
        );
        config::set_external_root_override(None);
    }

    /// The observer reads the ledger without the write lock, so whatever new
    /// ledger it sees must already have its journal entry; otherwise it reads
    /// the gap as an unknown author and wakes the writer's own thread.
    #[test]
    fn the_new_ledger_is_never_visible_before_its_journal_entry() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let root = tempfile::tempdir().unwrap();
        let root_path = root.path().to_path_buf();
        config::set_external_root_override(Some(root_path.clone()));
        attention_in_use(root.path());
        let ledger = root.path().join("bullseye.yaml");
        store::save(&ledger, &file_with(&[("T1", "start")])).unwrap();
        let first = store::compute_content_hash(&store::parse_file_raw(&ledger).unwrap());

        let done = std::sync::Arc::new(AtomicBool::new(false));
        let reader = {
            let (ledger, first, done) = (ledger.clone(), first.clone(), done.clone());
            std::thread::spawn(move || {
                config::set_external_root_override(Some(root_path));
                let mut seen = 0;
                while !done.load(Ordering::Acquire) {
                    let Ok(file) = store::parse_file_raw(&ledger) else {
                        continue;
                    };
                    let hash = store::compute_content_hash(&file);
                    if hash != first {
                        seen += 1;
                        if authors(&ledger, &first, &hash).is_none() {
                            return Err(hash);
                        }
                    }
                }
                Ok(seen)
            })
        };
        for n in 0..100 {
            store::with_locked_mutation(&ledger, |file| {
                file.targets.get_mut("T1").unwrap().name = format!("n{n}");
                Ok::<(), crate::api::CodedError>(())
            })
            .unwrap();
        }
        done.store(true, Ordering::Release);
        let outcome = reader.join().unwrap();
        config::set_external_root_override(None);
        let seen = outcome
            .unwrap_or_else(|hash| panic!("ledger {hash} was visible with no journal entry"));
        assert!(seen > 0, "the reader never saw a changed ledger");
    }
}
