//! `wikifier ready --json`: one line saying whether the map can answer, for the harness and
//! for an agent that wants to know before it asks. Emits the canonical 5-state `health`
//! (`UNINDEXED | INDEXING | READY_EMPTY | READY | ERROR`) via `velum::health::HealthState`
//! alongside existing readiness fields (`ready == health.is_ready()`), and never emits
//! `PASS` as a health state.

use std::path::Path;

use crate::api::VERSION;
use crate::fresh::{self, Verdict};
use crate::jsonutil::Json;
use crate::root_guard::{self, root_error_type};
use crate::scope;
use crate::velum::health::{HealthState, ReadyEnvelope};
use crate::velum::root::RootError;

/// The most characters a summary may take. Longer clauses are dropped, never cut.
const SUMMARY_CAP: usize = 158;

/// Formats a refused project root (`$HOME`, filesystem root, unsafe path) as a `ReadyEnvelope`
/// JSON error with `health: "ERROR"` and `ready: false`.
pub fn refused_json(err: &RootError) -> Json {
    let summary = err.to_string();
    let env = ReadyEnvelope::new("wikifier", VERSION, HealthState::Error, summary.clone())
        .with_state("error")
        .with_fix("pass --project-root <git-repo> or --allow-home-root");
    let mut out = crate::mcp_compact::velum_to_json(env.to_json());
    out.insert("success", Json::Bool(false));
    out.insert("error", Json::String(summary));
    out.insert("error_type", Json::String(root_error_type(err).into()));
    out
}

/// The readiness answer for `root`, enforcing `$HOME` and filesystem-root refusal.
pub fn ready(root: &Path) -> Json {
    ready_with_options(root, false)
}

/// The readiness answer for `root`. `health` is strictly one of the 5 `HealthState` values
/// (`UNINDEXED`, `INDEXING`, `READY_EMPTY`, `READY`, `ERROR`) and `ready == health.is_ready()`.
pub fn ready_with_options(root: &Path, allow_home_root: bool) -> Json {
    let resolved = match root_guard::resolve_project_root(root, allow_home_root) {
        Ok(res) => res.root,
        Err(err) => return refused_json(&err),
    };
    if !resolved.is_dir() {
        let msg = format!("project root does not exist: {}", resolved.display());
        let env = ReadyEnvelope::new("wikifier", VERSION, HealthState::Error, msg.clone())
            .with_state("error")
            .with_fix("pass --project-root <existing-directory>");
        let mut out = crate::mcp_compact::velum_to_json(env.to_json());
        out.insert("success", Json::Bool(false));
        out.insert("error", Json::String(msg));
        out.insert("error_type", Json::String("ProjectRootError".into()));
        return out;
    }

    // The disabled set decides which tools the fix may name (C3).
    let _ = crate::mcp::configure();
    let update = crate::hints::call("update_maps", "", "wikifier update-maps");

    if let Some(job) = crate::warm::active_indexing_job(&resolved) {
        let summary = fit(vec![
            (
                0,
                format!("indexing in progress ({}: {})", job.job_id, job.progress),
            ),
            (
                1,
                "reads wait briefly or return indexing progress".to_string(),
            ),
        ]);
        let env = ReadyEnvelope::new("wikifier", VERSION, HealthState::Indexing, summary)
            .with_state("indexing");
        debug_assert!(env.is_consistent());
        let mut out = crate::mcp_compact::velum_to_json(env.to_json());
        out.insert("success", Json::Bool(true));
        out.insert("job_id", Json::String(job.job_id));
        return out;
    }

    if let Err(msg) = crate::cache::check_store_integrity(&resolved) {
        let env = ReadyEnvelope::new("wikifier", VERSION, HealthState::Error, msg.clone())
            .with_state("error")
            .with_fix("inspect or repair corrupt store files before rebuilding");
        debug_assert!(env.is_consistent());
        let mut out = crate::mcp_compact::velum_to_json(env.to_json());
        out.insert("success", Json::Bool(false));
        out.insert("error", Json::String(msg));
        out.insert("error_type", Json::String("CorruptStoreError".into()));
        return out;
    }

    let sc = scope::detect(&resolved);
    let paths = crate::cache::all_paths(&resolved);
    let built_empty = paths.is_empty()
        && crate::maps_out::read_status(&resolved)
            .get("map_complete")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

    let (health, state, summary, fix): (HealthState, &str, String, Option<String>) = if sc.container
    {
        // A folder of projects is not refused: a lookup whose file path starts with a
        // project's folder, or that passes project_root, answers for that project.
        let first = sc.child_sample.first().cloned().unwrap_or_default();
        (
                HealthState::Ready,
                "ready",
                format!(
                    "a folder of {} projects, not one: a lookup answers for the project its file path starts with ({first}/...) or its project_root names",
                    sc.child_count
                ),
                None,
            )
    } else if !sc.missing_dirs.is_empty() {
        (
            HealthState::Error,
            "damaged",
            list_clause(
                "map_paths.txt names folders that do not exist: ",
                &sc.missing_dirs,
                SUMMARY_CAP,
            ),
            Some("edit map_paths.txt (one existing folder per line)".to_string()),
        )
    } else if built_empty {
        (
            HealthState::ReadyEmpty,
            "ready_empty",
            fit(vec![
                (
                    0,
                    "map built, 0 parseable source files in scope".to_string(),
                ),
                (1, format!("scope: {}", scope_text(&sc))),
            ]),
            None,
        )
    } else if paths.is_empty() {
        (
            HealthState::Unindexed,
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
        let edges = crate::cache::edges(&resolved).len();
        let counts = format!("{} files mapped, {edges} edges", paths.len());
        let behind = matches!(fresh::check(&resolved, Some(&sc)), Verdict::Behind);
        let behind_text = "behind the last commit, the next lookup refreshes it".to_string();
        // Files edited, added or removed since the map was made, committed or not.
        let on_disk = if behind {
            None
        } else {
            fresh::disk_changes(&resolved).filter(|found| found.total() > 0)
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
            if crate::layout::opted_in(&resolved) {
                "documents written"
            } else {
                "map built for lookups only"
            }
            .to_string(),
        ));
        clauses.push((4, format!("scope: {}", scope_text(&sc))));
        (HealthState::Ready, "ready", fit(clauses), fix)
    };

    let has_built_map = (!paths.is_empty() || built_empty) && !sc.container;
    let behind_commits = if has_built_map {
        fresh::behind_commits(&resolved)
    } else {
        None
    };
    let analysed_at = if has_built_map {
        fresh::analysed_at(&resolved)
    } else {
        None
    };

    let mut env = ReadyEnvelope::new("wikifier", VERSION, health, summary).with_state(state);
    if let Some(fix) = fix {
        env = env.with_fix(fix);
    }
    if let Some(behind) = behind_commits.filter(|b| *b >= 0) {
        env = env.with_behind_commits(behind as u64);
    }
    if let Some(at) = analysed_at {
        env = env.with_analysed_at(at);
    }
    debug_assert!(env.is_consistent());
    let mut out = crate::mcp_compact::velum_to_json(env.to_json());
    out.insert("success", Json::Bool(true));
    out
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
