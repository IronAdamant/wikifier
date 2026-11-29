//! `wikifier ready --json`: one line saying whether the map can answer, for the harness and
//! for an agent that wants to know before it asks. It reads counters and one or two file
//! times; it walks no source tree beyond the top-level folders.

use std::path::Path;
use std::time::SystemTime;

use crate::api::VERSION;
use crate::jsonutil::Json;
use crate::scope;

/// The readiness answer for `root`. `state` is `ready`, `empty`, `stale` or `damaged`.
pub fn ready(root: &Path) -> Json {
    // The disabled set decides which tools the fix may name (C3).
    let _ = crate::mcp::configure();
    let update = crate::hints::call("update_maps", "", "wikifier update-maps");
    let sc = scope::detect(root);
    let paths = crate::cache::all_paths(root);
    let (state, summary, fix): (&str, String, Option<String>) = if sc.container {
        (
            "damaged",
            format!(
                "{} looks like a container of {} projects, not one project",
                root.display(),
                sc.child_count
            ),
            Some("start the server in one project folder".to_string()),
        )
    } else if !sc.missing_dirs.is_empty() {
        (
            "damaged",
            format!(
                "map_paths.txt names folders that do not exist: {}",
                sc.missing_dirs.join(", ")
            ),
            Some("edit map_paths.txt (one existing folder per line)".to_string()),
        )
    } else if paths.is_empty() {
        (
            "empty",
            format!(
                "no map yet (scope: {}); the first dependents, dependencies, cycles or list_paths call builds it",
                scope_text(&sc)
            ),
            Some(update),
        )
    } else {
        let edges = crate::cache::edges(root).len();
        let mut summary = format!(
            "{} files mapped, {edges} edges, {}; scope: {}",
            paths.len(),
            if crate::layout::opted_in(root) {
                "documents written"
            } else {
                "map built for lookups only"
            },
            scope_text(&sc)
        );
        let mut fix = None;
        let mut state = "ready";
        if !sc.uncovered.is_empty() {
            let list = sc
                .uncovered
                .iter()
                .map(|(d, n)| format!("{d}/ ({n} files)"))
                .collect::<Vec<_>>()
                .join(", ");
            summary.push_str(&format!("; outside the scope: {list}"));
            fix = Some(crate::hints::call(
                "update_maps",
                "{\"add_uncovered\":true}",
                "wikifier update-maps --add-uncovered",
            ));
        }
        if behind_head(root) {
            state = "stale";
            summary.push_str("; the map is older than the last commit or checkout");
            if fix.is_none() {
                fix = Some(update);
            }
        }
        (state, summary, fix)
    };
    let mut summary = summary;
    if summary.len() > 158 {
        let mut cut = 157;
        while !summary.is_char_boundary(cut) {
            cut -= 1;
        }
        summary.truncate(cut);
        summary.push('…');
    }
    Json::obj(vec![
        ("success", Json::Bool(true)),
        ("tool", Json::String("wikifier".into())),
        ("version", Json::String(VERSION.into())),
        ("ready", Json::Bool(state == "ready")),
        ("state", Json::String(state.into())),
        ("summary", Json::String(summary)),
        ("fix", fix.map(Json::String).unwrap_or(Json::Null)),
    ])
}

fn scope_text(sc: &scope::Scope) -> String {
    if sc.full_tree || sc.prefixes.is_empty() {
        "whole tree".to_string()
    } else {
        sc.prefixes.join(", ")
    }
}

/// True when git's HEAD log changed after the map was last built. Cheap: two file times.
/// A repository without a `.git` folder (a worktree, no git) is never reported stale.
fn behind_head(root: &Path) -> bool {
    let time = |p: std::path::PathBuf| -> Option<SystemTime> {
        std::fs::metadata(p).ok()?.modified().ok()
    };
    let built = time(crate::layout::staging(root).join("incremental_status.json"));
    let head = time(root.join(".git").join("logs").join("HEAD"));
    matches!((built, head), (Some(built), Some(head)) if head > built)
}
