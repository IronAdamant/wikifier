//! `wikifier ready --json`: one line saying whether the map can answer, for the harness and
//! for an agent that wants to know before it asks. It reads counters, one small status file
//! and git's HEAD, and stats the mapped files. A map that is behind
//! the last commit, or one with files edited on disk since it was made, is ready: every
//! reading tool brings it up to date before it answers, so nothing has to be done by hand
//! (`fresh.rs`). The line says so, in whole clauses, so a reader is not told the counts are
//! current when they are not. The disk check is a walk and a stat per mapped file.

use std::path::Path;

use crate::api::VERSION;
use crate::fresh::{self, Verdict};
use crate::jsonutil::Json;
use crate::scope;

/// The most characters a summary may take. Longer clauses are dropped, never cut.
const SUMMARY_CAP: usize = 158;

/// The readiness answer for `root`. `state` is `ready`, `empty` or `damaged`. A map that is
/// behind a commit is `ready` and says that the next lookup refreshes it.
pub fn ready(root: &Path) -> Json {
    // The disabled set decides which tools the fix may name (C3).
    let _ = crate::mcp::configure();
    let update = crate::hints::call("update_maps", "", "wikifier update-maps");
    let sc = scope::detect(root);
    let paths = crate::cache::all_paths(root);
    let (state, summary, fix): (&str, String, Option<String>) = if sc.container {
        // A folder of projects is not refused: a lookup whose file path starts with a
        // project's folder, or that passes project_root, answers for that project.
        let first = sc.child_sample.first().cloned().unwrap_or_default();
        (
            "ready",
            format!(
                "a folder of {} projects, not one: a lookup answers for the project its file path starts with ({first}/...) or its project_root names",
                sc.child_count
            ),
            None,
        )
    } else if !sc.missing_dirs.is_empty() {
        (
            "damaged",
            list_clause(
                "map_paths.txt names folders that do not exist: ",
                &sc.missing_dirs,
                SUMMARY_CAP,
            ),
            Some("edit map_paths.txt (one existing folder per line)".to_string()),
        )
    } else if paths.is_empty() {
        (
            "empty",
            fit(vec![
                (
                    0,
                    "no map yet; lookups run in memory without writing files".to_string(),
                ),
                (1, format!("scope: {}", scope_text(&sc))),
            ]),
            Some(update),
        )
    } else {
        let edges = crate::cache::edges(root).len();
        let counts = format!("{} files mapped, {edges} edges", paths.len());
        let behind = matches!(fresh::check(root, Some(&sc)), Verdict::Behind);
        let behind_text = "behind the last commit, the next lookup refreshes it".to_string();
        // Files edited, added or removed since the map was made, committed or not.
        let on_disk = if behind {
            None
        } else {
            fresh::disk_changes(root).filter(|found| found.total() > 0)
        };
        let disk_text = on_disk.map(|found| {
            format!(
                "{} changed since the map, the next lookup refreshes it",
                found.phrase()
            )
        });
        let mut fix = None;
        let mut clauses = vec![(0, counts.clone())];
        if behind {
            clauses.push((1, behind_text.clone()));
        }
        if let Some(text) = &disk_text {
            clauses.push((1, text.clone()));
        }
        if !sc.uncovered.is_empty() {
            let list: Vec<String> = sc
                .uncovered
                .iter()
                .map(|(d, n)| format!("{d}/ ({n} files)"))
                .collect();
            // What is left of the line once the clauses that must stay are in.
            let fixed = counts.len()
                + if behind { behind_text.len() + 2 } else { 0 }
                + disk_text.as_ref().map_or(0, |t| t.len() + 2)
                + 2;
            clauses.push((
                2,
                list_clause(
                    "outside the scope: ",
                    &list,
                    SUMMARY_CAP.saturating_sub(fixed),
                ),
            ));
            fix = Some(crate::hints::call(
                "update_maps",
                "{\"add_uncovered\":true}",
                "wikifier update-maps --add-uncovered",
            ));
        }
        clauses.push((
            3,
            if crate::layout::opted_in(root) {
                "documents written"
            } else {
                "map built for lookups only"
            }
            .to_string(),
        ));
        clauses.push((4, format!("scope: {}", scope_text(&sc))));
        ("ready", fit(clauses), fix)
    };
    let behind_commits = if paths.is_empty() || sc.container {
        None
    } else {
        fresh::behind_commits(root)
    };
    let analysed_at = if paths.is_empty() || sc.container {
        None
    } else {
        fresh::analysed_at(root)
    };
    Json::obj(vec![
        ("success", Json::Bool(true)),
        ("tool", Json::String("wikifier".into())),
        ("version", Json::String(VERSION.into())),
        ("ready", Json::Bool(state == "ready")),
        ("state", Json::String(state.into())),
        ("summary", Json::String(summary)),
        ("fix", fix.map(Json::String).unwrap_or(Json::Null)),
        (
            "behind_commits",
            behind_commits.map(Json::Int).unwrap_or(Json::Null),
        ),
        (
            "analysed_at",
            analysed_at.map(Json::String).unwrap_or(Json::Null),
        ),
    ])
}

fn scope_text(sc: &scope::Scope) -> String {
    if sc.full_tree || sc.prefixes.is_empty() {
        "whole tree".to_string()
    } else {
        sc.prefixes.join(", ")
    }
}

/// Join whole clauses with `; ` in the order given. While the line is over the cap, the
/// clause with the highest rank (the least important) goes; the clause of rank 0 stays.
fn fit(mut clauses: Vec<(u8, String)>) -> String {
    loop {
        let len = clauses.iter().map(|(_, c)| c.len()).sum::<usize>() + 2 * (clauses.len() - 1);
        if len <= SUMMARY_CAP || clauses.len() == 1 {
            break;
        }
        let drop = clauses
            .iter()
            .enumerate()
            .max_by_key(|(i, (rank, _))| (*rank, *i))
            .map(|(i, _)| i)
            .unwrap_or(0);
        clauses.remove(drop);
    }
    clauses
        .into_iter()
        .map(|(_, c)| c)
        .collect::<Vec<_>>()
        .join("; ")
}

/// `prefix` and the items joined by commas, as many whole items as fit in `max`
/// characters, then `, +N more`. At least one item is always named.
fn list_clause(prefix: &str, items: &[String], max: usize) -> String {
    for shown in (1..=items.len()).rev() {
        let mut text = format!("{prefix}{}", items[..shown].join(", "));
        if shown < items.len() {
            text.push_str(&format!(", +{} more", items.len() - shown));
        }
        if text.len() <= max || shown == 1 {
            return text;
        }
    }
    prefix.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_drops_the_least_important_whole_clause_first() {
        let long = "x".repeat(90);
        let kept = fit(vec![
            (0, "counts".to_string()),
            (1, long.clone()),
            (2, "documents written".to_string()),
            (3, format!("scope: {long}")),
        ]);
        assert_eq!(kept, format!("counts; {long}; documents written"));
        let alone = fit(vec![(0, "a".repeat(200)), (1, "b".to_string())]);
        assert_eq!(alone, "a".repeat(200));
    }

    #[test]
    fn a_list_is_shortened_by_whole_items() {
        let items: Vec<String> = (0..10).map(|i| format!("folder{i}/ (3 files)")).collect();
        let text = list_clause("outside: ", &items, 60);
        assert!(text.len() <= 60, "{text}");
        assert!(text.ends_with(" more"), "{text}");
        assert!(
            text.contains("folder0/ (3 files), folder1/ (3 files)"),
            "{text}"
        );
        let one = list_clause("outside: ", &items, 5);
        assert!(
            one.starts_with("outside: folder0/ (3 files), +9 more"),
            "{one}"
        );
        assert_eq!(list_clause("a: ", &items[..1], 1), "a: folder0/ (3 files)");
    }
}
