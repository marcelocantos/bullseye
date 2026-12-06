// Copyright 2026 Marcelo Cantos
// SPDX-License-Identifier: Apache-2.0

//! Explicit PO bookkeeping, separate from observable intent and source evidence.
//! The managed context block keeps schema-7 readers/writers compatible. Only a
//! fully validated block is removed from the observer's semantic projection.

use super::*;

const BEGIN: &str = "\n\n<!-- bullseye:po-dispositions:v1 -->\n";
const END: &str = "\n<!-- /bullseye:po-dispositions -->";
const MAX_BYTES: usize = 256 * 1024;
const MAX_REPORTS: usize = 1024;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Decision {
    decision: String,
    reason: String,
    #[serde(default)]
    evidence: Vec<String>,
    #[serde(default)]
    wake_id: Option<String>,
}

impl Decision {
    fn validate(&self) -> Result<(), String> {
        bounded(&self.decision, 128)?;
        bounded(&self.reason, 16 * 1024)?;
        if self.evidence.len() > 32 {
            return Err("at most 32 evidence references are allowed".into());
        }
        for reference in &self.evidence {
            bounded(reference, 4096)?;
        }
        if let Some(id) = &self.wake_id {
            bounded(id, 256)?;
        }
        Ok(())
    }
}

fn bounded(value: &str, max: usize) -> Result<(), String> {
    if value.trim().is_empty() || value.len() > max {
        return Err(format!(
            "disposition strings must be nonempty and at most {max} bytes"
        ));
    }
    Ok(())
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Record {
    owner_thread: String,
    decision: Decision,
    created_at: i64,
    updated_at: i64,
}

#[derive(Default, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Book {
    reports: BTreeMap<String, Record>,
}

fn split(context: &str) -> Result<Option<(Book, String, usize)>, String> {
    let Some((before, rest)) = context.split_once(BEGIN) else {
        if context.contains("<!-- bullseye:po-dispositions:")
            || context.contains("<!-- /bullseye:po-dispositions")
        {
            return Err("invalid PO disposition block; preserved for manual inspection".into());
        }
        return Ok(None);
    };
    let (body, after) = rest
        .split_once(END)
        .ok_or("unterminated PO disposition block")?;
    if body.len() > MAX_BYTES
        || before.contains("<!-- bullseye:po-dispositions:")
        || before.contains("<!-- /bullseye:po-dispositions")
        || after.contains("<!-- bullseye:po-dispositions:")
        || after.contains("<!-- /bullseye:po-dispositions")
    {
        return Err("oversized or ambiguous PO disposition block".into());
    }
    let book: Book = serde_json::from_str(body).map_err(|_| "invalid PO disposition metadata")?;
    if book.reports.len() > MAX_REPORTS {
        return Err("PO disposition report limit exceeded".into());
    }
    for (id, record) in &book.reports {
        bounded(id, 256)?;
        bounded(&record.owner_thread, 1024)?;
        record.decision.validate()?;
        if record.created_at < 0 || record.updated_at < record.created_at {
            return Err("invalid PO disposition timestamps".into());
        }
    }
    Ok(Some((book, format!("{before}{after}"), before.len())))
}

pub(super) fn semantic_context(context: &str) -> String {
    match split(context) {
        Ok(Some((_, intent, _))) => intent,
        _ => context.into(), // Invalid/unknown metadata is observable, never hidden.
    }
}

fn upsert(
    context: &str,
    owner: &str,
    report: &str,
    decision: &Decision,
    now: i64,
) -> Result<Option<String>, String> {
    decision.validate()?;
    bounded(report, 256)?;
    let (mut book, intent, offset) =
        split(context)?.unwrap_or_else(|| (Book::default(), context.into(), context.len()));
    if book
        .reports
        .get(report)
        .is_some_and(|old| old.owner_thread == owner && old.decision == *decision)
    {
        return Ok(None);
    }
    let created_at = book.reports.get(report).map_or(now, |old| old.created_at);
    let updated_at = book
        .reports
        .get(report)
        .map_or(now, |old| old.updated_at.max(now));
    book.reports.insert(
        report.into(),
        Record {
            owner_thread: owner.into(),
            decision: decision.clone(),
            created_at,
            updated_at,
        },
    );
    if book.reports.len() > MAX_REPORTS {
        return Err("PO disposition report limit exceeded".into());
    }
    let body = serde_json::to_string_pretty(&book).map_err(|e| e.to_string())?;
    if body.len() > MAX_BYTES {
        return Err("PO disposition metadata exceeds 256 KiB".into());
    }
    Ok(Some(format!(
        "{}{BEGIN}{body}{END}{}",
        &intent[..offset],
        &intent[offset..]
    )))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    target: String,
    report_id: String,
    decision: String,
    reason: String,
    #[serde(default)]
    evidence: Vec<String>,
    #[serde(default)]
    wake_id: Option<String>,
}

pub(super) fn request(ledger: &Path, owner: &str, input: Option<&str>) -> Result<String, String> {
    let input =
        input.ok_or("disposition requires target, report_id, decision and reason in config")?;
    if input.len() > MAX_BYTES {
        return Err("disposition input exceeds 256 KiB".into());
    }
    let input: Input = serde_yaml_ng::from_str(input).map_err(|e| e.to_string())?;
    let decision = Decision {
        decision: input.decision,
        reason: input.reason,
        evidence: input.evidence,
        wake_id: input.wake_id,
    };
    let mut unchanged = false;
    let result = store::with_locked_mutation(ledger, |file| -> Result<(), String> {
        unchanged = false;
        let target = file
            .targets
            .get_mut(&input.target)
            .ok_or("unknown disposition target")?;
        match upsert(
            &target.context,
            owner,
            &input.report_id,
            &decision,
            chrono::Utc::now().timestamp(),
        )? {
            Some(context) => target.context = context,
            None => {
                // Abort persistence as well as the mutation: a retry must not
                // rewrite YAML or create a commit in commit-mode ledgers.
                unchanged = true;
                return Err("identical disposition".into());
            }
        }
        Ok(())
    });
    if !unchanged {
        result.map_err(|e| e.to_string())?;
    }
    Ok(json!({"ledger":ledger,"op":"disposition","target":input.target,"report_id":input.report_id,"changed":!unchanged}).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decision() -> Decision {
        Decision {
            decision: "accepted".into(),
            reason: "Verified against the ledger".into(),
            evidence: vec!["https://example.com/evidence".into()],
            wake_id: Some("wake-1".into()),
        }
    }

    #[test]
    fn upsert_is_idempotent_and_only_metadata_is_hidden() {
        for intent in [
            "",
            "Local analysis\n",
            "<!-- bullseye:issuepipe:v1 -->\n{}\n<!-- /bullseye:issuepipe -->\nLocal analysis",
        ] {
            let text = upsert(intent, "owner", "report", &decision(), 10)
                .unwrap()
                .unwrap();
            assert_eq!(semantic_context(&text), intent);
            assert!(
                upsert(&text, "owner", "report", &decision(), 20)
                    .unwrap()
                    .is_none()
            );
            let mut changed = decision();
            changed.decision = "fixed".into();
            let text = upsert(&text, "owner", "report", &changed, 20)
                .unwrap()
                .unwrap();
            let (book, _, _) = split(&text).unwrap().unwrap();
            assert_eq!(book.reports.len(), 1);
            assert_eq!(book.reports["report"].created_at, 10);
            assert_eq!(book.reports["report"].updated_at, 20);
            let external = format!("{text}\nExternal comment evidence");
            assert_eq!(
                semantic_context(&external),
                format!("{intent}\nExternal comment evidence")
            );
            assert_eq!(
                semantic_context(&text.replace("\"reports\"", "\"unknown\"")),
                text.replace("\"reports\"", "\"unknown\"")
            );
            assert!(upsert(&format!("{text}{text}"), "owner", "report", &changed, 30).is_err());
        }
    }

    #[cfg(unix)]
    #[test]
    fn operation_preserves_concurrent_intent_and_retry_never_persists() {
        use std::os::unix::fs::MetadataExt;
        let dir = tempfile::tempdir().unwrap();
        let ledger = dir.path().join("bullseye.yaml");
        let mut file = super::super::tests::file();
        file.targets.get_mut("T2").unwrap().context = "Unobserved external change".into();
        store::save(&ledger, &file).unwrap();
        let input = r#"{"target":"T2","report_id":"external-report","decision":"accepted","reason":"Verified"}"#;
        let before = super::super::semantic(&file);
        let result: Value =
            serde_json::from_str(&request(&ledger, "owner", Some(input)).unwrap()).unwrap();
        assert_eq!(result["changed"], true);
        let saved = super::super::load_ledger(&ledger).unwrap();
        assert_eq!(super::super::semantic(&saved), before);
        let bytes = std::fs::read(&ledger).unwrap();
        let inode = std::fs::metadata(&ledger).unwrap().ino();
        let result: Value =
            serde_json::from_str(&request(&ledger, "owner", Some(input)).unwrap()).unwrap();
        assert_eq!(result["changed"], false);
        assert_eq!(std::fs::metadata(&ledger).unwrap().ino(), inode);
        assert_eq!(std::fs::read(&ledger).unwrap(), bytes);
        let mut watch = super::super::tests::watch(&file);
        // Baseline has not seen the external intent yet. Disposing its report
        // never advances that baseline or swallows the pending change.
        watch.observation.targets.get_mut("T2").unwrap()["context"] = json!("Old intent");
        super::super::observe(&mut watch, &saved, 1, Local::now().date_naive());
        assert!(
            watch
                .observation
                .queued
                .values()
                .any(|r| r.target == "T2" && r.kind == "ledger_changed")
        );
    }

    #[test]
    fn source_comment_updates_keep_dispositions_and_remain_observable() {
        use crate::github_issues::{MasterComment, MasterIssue, apply_issues};
        let mut file = super::super::tests::file();
        let mut issue = MasterIssue {
            issue_node_id: "issue-node".into(),
            repo_id: 42,
            number: 1,
            title: "Report".into(),
            state: "open".into(),
            rev: 1,
            ..Default::default()
        };
        let today = Local::now().date_naive();
        apply_issues(&mut file, &[issue.clone()], today).unwrap();
        let target = file.targets.get_mut("GH42-1").unwrap();
        target.context = upsert(&target.context, "owner", "issue-node", &decision(), 10)
            .unwrap()
            .unwrap();
        let before = super::super::semantic(&file);
        issue.rev = 2;
        issue.comments.push(MasterComment {
            comment_node_id: "comment-node".into(),
            body: "New external evidence".into(),
            rev: 2,
            ..Default::default()
        });
        apply_issues(&mut file, &[issue], today).unwrap();
        let context = &file.targets["GH42-1"].context;
        assert_eq!(split(context).unwrap().unwrap().0.reports.len(), 1);
        assert!(context.contains("New external evidence"));
        assert_ne!(super::super::semantic(&file), before);
    }
}
