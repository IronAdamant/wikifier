//! Files changed across multiple live git branches, combined with the change journal.
//!
//! At the start of a lane, an agent or lead can ask which files every active branch is
//! appending to (shared registries, routers, manifests) so they can split or coordinate
//! before merge conflicts happen.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::{Command, Stdio};

use crate::jsonutil::Json;

pub const DEFAULT_MIN_BRANCHES: usize = 2;
pub const DEFAULT_LIMIT: usize = 20;

fn git_stdout(root: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let out = Command::new("git")
        .arg("--no-optional-locks")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .arg("-C")
        .arg(root)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    out.status.success().then_some(out.stdout)
}

fn git_text(root: &Path, args: &[&str]) -> Option<String> {
    let bytes = git_stdout(root, args)?;
    Some(String::from_utf8_lossy(&bytes).trim().to_string())
}

fn local_branches(root: &Path) -> Option<Vec<String>> {
    let text = git_text(
        root,
        &["for-each-ref", "--format=%(refname:short)", "refs/heads/"],
    )?;
    Some(
        text.lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_string)
            .collect(),
    )
}

fn resolve_base(root: &Path, given: Option<&str>, branches: &[String]) -> String {
    if let Some(b) = given.map(str::trim).filter(|s| !s.is_empty()) {
        return b.to_string();
    }
    for candidate in ["main", "master"] {
        if branches.iter().any(|b| b == candidate) {
            return candidate.to_string();
        }
    }
    git_text(root, &["symbolic-ref", "--short", "HEAD"]).unwrap_or_else(|| "HEAD".to_string())
}

fn branch_changed_files(root: &Path, base: &str, branch: &str) -> Vec<String> {
    let range = format!("{base}...{branch}");
    let Some(bytes) = git_stdout(
        root,
        &[
            "diff",
            "--name-only",
            "-z",
            "--end-of-options",
            &range,
            "--",
        ],
    ) else {
        return Vec::new();
    };
    String::from_utf8_lossy(&bytes)
        .split('\0')
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect()
}

/// Files touched across live local git branches since their merge-base with `base`,
/// enriched with counts and latest rationale from Wikifier's change journal.
pub fn report(
    root: &Path,
    base: Option<&str>,
    min_branches: usize,
    limit: usize,
    directory: Option<&str>,
) -> Json {
    if let Some(raw) = base.map(str::trim).filter(|s| !s.is_empty()) {
        if raw.starts_with('-') {
            return Json::obj(vec![
                ("success", Json::Bool(false)),
                (
                    "error",
                    Json::String(format!(
                        "invalid base ref '{raw}': ref cannot start with '-'"
                    )),
                ),
                ("error_type", Json::String("InvalidArguments".into())),
            ]);
        }
    }
    let dir_prefix = directory.and_then(|d| {
        let slashed = d.replace('\\', "/");
        let mut s = slashed.trim();
        while let Some(rest) = s.strip_prefix("./") {
            s = rest;
        }
        let s = s.trim_matches('/');
        if s.is_empty() || s == "." {
            None
        } else {
            Some(s.to_string())
        }
    });
    let min_branches = min_branches.max(1);
    let journal = crate::api::read_journal(root, None);
    let journal_entries_read = journal.len();
    let mut journal_hits: BTreeMap<String, usize> = BTreeMap::new();
    let mut last_reason: BTreeMap<String, String> = BTreeMap::new();
    for entry in &journal {
        let file = entry.file.replace('\\', "/");
        if file.is_empty() {
            continue;
        }
        *journal_hits.entry(file.clone()).or_insert(0) += 1;
        if !entry.reason.is_empty() {
            last_reason.insert(file, entry.reason.clone());
        }
    }

    let Some(all_branches) = local_branches(root) else {
        return Json::obj(vec![
            ("success", Json::Bool(true)),
            ("base", Json::String(base.unwrap_or("").into())),
            ("branches_checked", Json::Array(vec![])),
            ("journal_entries_read", Json::Int(journal_entries_read as i64)),
            ("min_branches", Json::Int(min_branches as i64)),
            ("hot_files_total", Json::Int(0)),
            ("hot_files", Json::Array(vec![])),
            (
                "why_empty",
                Json::String(format!(
                    "not a git repository (read {journal_entries_read} journal entries); run inside a git checkout to compare live branches"
                )),
            ),
        ]);
    };

    let base_name = resolve_base(root, base, &all_branches);
    let base_rev = format!("{base_name}^{{commit}}");
    let base_sha = git_text(
        root,
        &["rev-parse", "--verify", "--end-of-options", &base_rev],
    );
    if base_sha.is_none() {
        return Json::obj(vec![
            ("success", Json::Bool(false)),
            (
                "error",
                Json::String(format!(
                    "unknown base ref '{base_name}': pass an existing branch or commit"
                )),
            ),
            ("error_type", Json::String("InvalidRef".into())),
        ]);
    }
    let mut checked: Vec<String> = Vec::new();
    let mut by_file: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

    for branch in &all_branches {
        if branch == &base_name {
            continue;
        }
        let branch_rev = format!("{branch}^{{commit}}");
        if let (Some(ref bsha), Some(ref tsha)) = (
            &base_sha,
            git_text(
                root,
                &["rev-parse", "--verify", "--end-of-options", &branch_rev],
            ),
        ) {
            if bsha == tsha {
                checked.push(branch.clone());
                continue;
            }
        }
        checked.push(branch.clone());
        for file in branch_changed_files(root, &base_name, branch) {
            if let Some(ref pref) = dir_prefix {
                if file != *pref && !file.starts_with(&format!("{pref}/")) {
                    continue;
                }
            }
            by_file.entry(file).or_default().insert(branch.clone());
        }
    }
    checked.sort();

    let mut ranked: Vec<(String, Vec<String>, usize, Option<String>)> = by_file
        .into_iter()
        .filter(|(_, branches)| branches.len() >= min_branches)
        .map(|(file, branches)| {
            let hits = journal_hits.get(&file).copied().unwrap_or(0);
            let reason = last_reason.get(&file).cloned();
            (file, branches.into_iter().collect(), hits, reason)
        })
        .collect();

    ranked.sort_by(|a, b| {
        b.1.len()
            .cmp(&a.1.len())
            .then_with(|| b.2.cmp(&a.2))
            .then_with(|| a.0.cmp(&b.0))
    });

    let total = ranked.len();
    let shown = if limit == 0 {
        ranked
    } else {
        ranked.into_iter().take(limit).collect()
    };
    let items: Vec<Json> = shown
        .into_iter()
        .map(|(file, branches, hits, reason)| {
            let mut pairs = vec![
                ("file", Json::String(file)),
                ("branch_count", Json::Int(branches.len() as i64)),
                (
                    "branches",
                    Json::Array(branches.into_iter().map(Json::String).collect()),
                ),
                ("journal_hits", Json::Int(hits as i64)),
            ];
            if let Some(reason) = reason {
                pairs.push(("last_reason", Json::String(reason)));
            }
            Json::obj(pairs)
        })
        .collect();

    let mut out = Json::obj(vec![
        ("success", Json::Bool(true)),
        ("base", Json::String(base_name.clone())),
        (
            "branches_checked",
            Json::Array(checked.iter().cloned().map(Json::String).collect()),
        ),
        (
            "journal_entries_read",
            Json::Int(journal_entries_read as i64),
        ),
        ("min_branches", Json::Int(min_branches as i64)),
        ("hot_files_total", Json::Int(total as i64)),
        ("hot_files", Json::Array(items)),
    ]);

    if total == 0 {
        let dir_note = dir_prefix
            .as_deref()
            .map(|d| format!(" under {d}/"))
            .unwrap_or_default();
        let why = if checked.is_empty() {
            format!(
                "read 0 live branches other than {base_name} and {journal_entries_read} journal entries{dir_note}; create or fetch feature branches to see cross-branch contention"
            )
        } else {
            format!(
                "read {} live branches against {base_name} and {journal_entries_read} journal entries{dir_note}; no file was changed by at least {min_branches} branches (pass min_branches: 1 to list single-branch edits)",
                checked.len()
            )
        };
        out.insert("why_empty", Json::String(why));
    }
    out
}
