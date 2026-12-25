//! `wikifier` CLI. Global `--target` / `--project-root` match the `wikifier.sh` launcher,
//! enforce dynamic git-root discovery and `$HOME`/filesystem-root refusal via `root_guard`,
//! and support fast incremental / async `--warm`.

use std::collections::BTreeMap;
use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use wikifier::api::{self, CLI_COMMANDS, VERSION};
use wikifier::root_guard;
use wikifier::timeutil::flush_stdout;

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.iter().any(|a| a == "--version" || a == "-V") {
        flush_stdout(&format!("wikifier {VERSION}\n"));
        return ExitCode::SUCCESS;
    }
    let (root, explicit_target, mut allow_home_root, top_warm, mut args) = extract_target(&args);
    if top_warm && (args.is_empty() || args[0].starts_with('-')) {
        args.insert(0, "warm".into());
    }
    if args.is_empty() || args[0] == "--help" || args[0] == "-h" {
        print_help();
        return ExitCode::SUCCESS;
    }
    let command = args.remove(0).replace('_', "-");
    // `<command> --help` and `help <command>` print help and run nothing. Before this,
    // `init --help` ran init and wrote ten files.
    if command == "help" {
        match args.first() {
            Some(topic) => print_command_help(&topic.replace('_', "-")),
            None => print_help(),
        }
        return ExitCode::SUCCESS;
    }
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print_command_help(&command);
        return ExitCode::SUCCESS;
    }
    if command == "mcp" {
        if !args.is_empty() {
            eprintln!(
                "error: unexpected argument(s) for `wikifier mcp`: {}",
                args.join(" ")
            );
            return ExitCode::from(2);
        }
        if let Err(e) = wikifier::mcp::serve_stdio() {
            eprintln!("error: {e}");
            return ExitCode::from(1);
        }
        return ExitCode::SUCCESS;
    }
    let mut flags: BTreeMap<String, String> = BTreeMap::new();
    if top_warm && command != "warm" {
        flags.insert("warm".into(), "true".into());
    }
    let mut positional = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if (a == "-r" || a == "--reason" || a == "--only") && i + 1 < args.len() {
            let key = if a == "--only" { "only" } else { "reasons" };
            let cur = flags.entry(key.into()).or_default();
            if !cur.is_empty() {
                cur.push('\n');
            }
            cur.push_str(&args[i + 1]);
            i += 2;
            continue;
        }
        if a == "--reasons" && i + 1 < args.len() {
            let spec = &args[i + 1];
            let text = if spec == "-" {
                let mut body = String::new();
                let _ = std::io::Read::read_to_string(&mut std::io::stdin(), &mut body);
                body
            } else {
                std::fs::read_to_string(spec).unwrap_or_default()
            };
            let cur = flags.entry("reasons".into()).or_default();
            for line in reason_lines(&text) {
                if !cur.is_empty() {
                    cur.push('\n');
                }
                cur.push_str(&line);
            }
            i += 2;
            continue;
        }
        if a == "--json"
            || a == "--full"
            || a == "--summary"
            || a == "--force"
            || a == "--stream"
            || a == "--quiet"
            || a == "--dry-run"
            || a == "--green"
            || a == "--no-copy"
            || a == "--no-gitignore"
            || a == "--no-map"
            || a == "--from-commits"
            || a == "--add-uncovered"
            || a == "--entropy"
            || a == "--allow-home-root"
            || a == "--background"
            || a == "--async"
            || a == "--worker"
            || a == "--warm"
            || a == "--verbose"
        {
            flags.insert(a.trim_start_matches('-').to_string(), "true".into());
            i += 1;
            continue;
        }
        if let Some(key) = a.strip_prefix("--") {
            if let Some((k, v)) = key.split_once('=') {
                flags.insert(k.to_string(), v.to_string());
                i += 1;
                continue;
            }
            if key == "base" {
                if i + 1 < args.len() {
                    flags.insert(key.to_string(), args[i + 1].clone());
                    i += 2;
                } else {
                    flags.insert(key.to_string(), String::new());
                    i += 1;
                }
                continue;
            }
            if i + 1 < args.len() && !args[i + 1].starts_with('-') {
                flags.insert(key.to_string(), args[i + 1].clone());
                i += 2;
                continue;
            }
            flags.insert(key.to_string(), "true".into());
            i += 1;
            continue;
        }
        positional.push(a.clone());
        i += 1;
    }
    if flags
        .get("allow-home-root")
        .or_else(|| flags.get("allow_home_root"))
        .is_some_and(|v| v == "true" || v == "1")
    {
        allow_home_root = true;
    }
    if allow_home_root {
        flags.insert("allow-home-root".into(), "true".into());
    }
    if command == "list-paths" {
        if let Some(p) = positional.first() {
            flags.entry("prefix".into()).or_insert_with(|| p.clone());
        }
    }
    if command == "journal" {
        if let Some(d) = positional.first() {
            flags.entry("date".into()).or_insert_with(|| d.clone());
        }
    }
    let candidate = if command == "init" && !explicit_target {
        positional.first().map(PathBuf::from).or(root)
    } else {
        root
    }
    .unwrap_or_else(|| env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));

    // If the implicit CWD is `$HOME` / root and an absolute file path inside a valid git
    // repo was passed, let `api::dispatch` route to that repo; otherwise validate upfront.
    let implicit_abs_file = !explicit_target
        && command != "init"
        && positional
            .first()
            .is_some_and(|p| std::path::Path::new(p).is_absolute());

    let root = if implicit_abs_file && root_guard::is_unsafe_implicit_root(&candidate) {
        candidate
    } else {
        match root_guard::resolve_project_root(&candidate, allow_home_root) {
            Ok(resolved) => {
                if resolved.ascended_to_git_root && command != "init" && !positional.is_empty() {
                    positional[0] = root_guard::rebase_file_for_root(
                        &resolved.original,
                        &resolved.root,
                        &positional[0],
                    );
                }
                if !resolved.root.is_dir() {
                    eprintln!(
                        "error: project root does not exist: {}",
                        resolved.root.display()
                    );
                    return ExitCode::from(1);
                }
                resolved.root
            }
            Err(err) => {
                if command == "ready" && !flags.contains_key("json") {
                    eprintln!("error: {err}");
                } else if command == "ready" {
                    flush_stdout(&format!("{}\n", wikifier::ready::refused_json(&err)));
                } else {
                    flush_stdout(&format!("{}\n", root_guard::root_error_json(&err)));
                }
                return ExitCode::from(1);
            }
        }
    };

    if !CLI_COMMANDS.contains(&command.as_str()) && command != "mcp" {
        // aliases already listed; unknown falls through to dispatch
    }
    let value = api::dispatch(&command, &root, &positional, &flags);
    let success = value
        .get("success")
        .and_then(|s| s.as_bool())
        .unwrap_or(false);
    if command == "ready" && !flags.contains_key("json") {
        if !success {
            let err = value.get("error").and_then(|v| v.as_str()).unwrap_or("");
            eprintln!("error: {err}");
            return ExitCode::from(1);
        }
        let text = |key: &str| value.get(key).and_then(|v| v.as_str()).unwrap_or("");
        let mut out = format!("{}\n", text("summary"));
        if !text("fix").is_empty() {
            out.push_str(&format!("fix: {}\n", text("fix")));
        }
        flush_stdout(&out);
        return ExitCode::SUCCESS;
    }
    let textual = flags
        .get("text")
        .map(|s| s == "true" || s == "1")
        .unwrap_or(false)
        || (command == "health" && flags.get("format").map(|s| s == "text").unwrap_or(false));
    if textual {
        if let Some(prose) = wikifier::text_out::render(&command, &value) {
            flush_stdout(&prose);
        } else {
            flush_stdout(&format!("{value}\n"));
        }
    } else {
        flush_stdout(&format!("{value}\n"));
    }
    if success {
        ExitCode::SUCCESS
    } else if value.get("error_type").and_then(|s| s.as_str()) == Some("ScopeError")
        && command == "autonomous-status"
    {
        ExitCode::from(2)
    } else {
        ExitCode::from(1)
    }
}

fn reason_lines(text: &str) -> Vec<String> {
    let trimmed = text.trim();
    if trimmed.starts_with('{') {
        if let Ok(wikifier::Json::Object(map)) = wikifier::jsonutil::parse(trimmed) {
            return map
                .into_iter()
                .filter_map(|(key, value)| value.as_str().map(|reason| format!("{key}={reason}")))
                .collect();
        }
    }
    text.lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                None
            } else {
                Some(line.to_string())
            }
        })
        .collect()
}

fn extract_target(args: &[String]) -> (Option<PathBuf>, bool, bool, bool, Vec<String>) {
    let mut root = env::var("WIKIFIER_PROJECT_ROOT")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .map(PathBuf::from);
    let mut explicit = false;
    let mut allow_home = false;
    let mut warm_flag = false;
    let mut rest: Vec<String> = Vec::new();
    let mut moved = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        // `--worktree` may come before the command, like `--target`; it is moved after it,
        // where the command's own flags are read.
        if (a == "--worktree" || a == "--worktree-root") && i + 1 < args.len() {
            moved.push(a.clone());
            moved.push(args[i + 1].clone());
            i += 2;
            continue;
        }
        if a.starts_with("--worktree=") || a.starts_with("--worktree-root=") {
            let (key, value) = a.split_once('=').unwrap_or((a, ""));
            moved.push(key.to_string());
            moved.push(value.to_string());
            i += 1;
            continue;
        }
        if (a == "--target" || a == "--project-root") && i + 1 < args.len() {
            root = Some(PathBuf::from(&args[i + 1]));
            explicit = true;
            i += 2;
            continue;
        }
        if let Some(v) = a
            .strip_prefix("--target=")
            .or_else(|| a.strip_prefix("--project-root="))
        {
            root = Some(PathBuf::from(v));
            explicit = true;
            i += 1;
            continue;
        }
        if a == "--allow-home-root" {
            allow_home = true;
            i += 1;
            continue;
        }
        if let Some(v) = a.strip_prefix("--allow-home-root=") {
            allow_home = v == "true" || v == "1";
            i += 1;
            continue;
        }
        if a == "--warm" && !rest.iter().any(|x| !x.starts_with('-')) {
            warm_flag = true;
            i += 1;
            continue;
        }
        rest.push(a.clone());
        i += 1;
    }
    rest.extend(moved);
    (root, explicit, allow_home, warm_flag, rest)
}

fn print_help() {
    let mut names = CLI_COMMANDS.to_vec();
    names.sort();
    flush_stdout(&format!(
        "wikifier {VERSION}\n\nUsage: wikifier [--project-root DIR] [--allow-home-root] [--warm] <command> [args]\n\nCommands:\n{}\n",
        names
            .iter()
            .map(|n| format!("  {n}"))
            .collect::<Vec<_>>()
            .join("\n")
    ));
}

/// One usage line and one sentence per command, for `wikifier <command> --help`.
fn command_help(command: &str) -> Option<(&'static str, &'static str)> {
    Some(match command {
        "check-changes" => ("check-changes", "Compare watched files with their Green baselines; mark drifted files Yellow and list them."),
        "record-change" => ("record-change FILE WHY [--no-map]", "Journal why FILE changed, mark it actionable, and add its pending item. A source file in the map scope that is new or changed is also parsed into the map (one file, no update-maps needed); --no-map or WIKIFIER_RECORD_MAP=0 skips that."),
        "mark-green" => ("mark-green FILE [WHY] [--force]", "Check FILE's wiki against its public symbols and mark it Green. --force needs WHY."),
        "record-changes" => ("record-changes [-r PATH=WHY]... [--reasons FILE] [--default WHY] [--only P]... [--since REF|A..B] [--from-commits] [--green] [--dry-run]", "Record every file git reports as changed, with reasons per path, glob, or dir/. At a merge: --since A..B --from-commits uses the commits' subjects as reasons."),
        "record-deletion" => ("record-deletion FILE [WHY]", "Journal a removed file, mark it Red, and drop it from the map."),
        "session-bootstrap" => ("session-bootstrap [--directory D] [--limit N]", "Readiness, health counts, next actions, and the mapped files (capped by --limit)."),
        "suggest-next" => ("suggest-next [--json|--text]", "The next agent actions, highest priority first."),
        "prepare-edit" => ("prepare-edit FILE", "Health status, wiki text, dependencies, and dependents of FILE before an edit."),
        "dependencies" => ("dependencies FILE [--full]", "What FILE imports. --full adds per-edge confidence records."),
        "dependents" => ("dependents FILE [--limit N]", "The mapped files that import FILE."),
        "why-file" => ("why-file FILE", "The journal reasons recorded for FILE."),
        "search-journal" => ("search-journal [TEXT] [--file F]", "Journal entries whose path or reason contains TEXT."),
        "list-paths" => ("list-paths [PREFIX] [--depth N|--recursive] [--max-files N]", "The folder card for PREFIX: its files and subfolders."),
        "cycles" => ("cycles [--max-items N] [--no-analysis]", "Import cycles with break hints and the most depended-on files."),
        "hot-files" => ("hot-files [--base REF] [--min-branches N] [--limit N] [--directory DIR]", "Files changed across multiple live git branches, ranked with change-journal hits."),
        "journal" => ("journal [YYYY-MM-DD] [--limit N]", "Journal entries for one day (today by default)."),
        "issues" => ("issues", "The same actions list as suggest-next."),
        "update-maps" => ("update-maps [--full] [--directory D] [--max-files N] [--stream] [--quiet] [--add-uncovered] [--warm]", "Parse changed files and rewrite the dependency map, library.md, and folder cards."),
        "health" => ("health [--summary] [--limit N] [--format text]", "The health matrix: counts and entries (Red and actionable Yellow first under --limit)."),
        "validate" => ("validate", "Check health coverage and that the forward and reverse indexes agree."),
        "rebuild-cache" => ("rebuild-cache", "Rebuild the reverse index from the forward index."),
        "seed-health" => ("seed-health", "Add Initial-stub health rows for mapped files that have none."),
        "seed-source-hashes" => ("seed-source-hashes", "Fill missing source hashes in health rows from the map."),
        "prune-pending" => ("prune-pending", "Drop pending items whose file is gone."),
        "prune-health" => ("prune-health [--deleted-missing]", "Drop health rows for files neither mapped nor watched; --deleted-missing also drops rows whose file is gone."),
        "heal-stubs" => ("heal-stubs [--dry-run] [--min-wiki-length N]", "Promote Initial stubs that already have a long enough wiki."),
        "healable-stubs" => ("healable-stubs [--min-wiki-length N]", "List Initial stubs that heal-stubs would promote."),
        "healing-stats" => ("healing-stats", "Counts of Initial stubs and healed rows."),
        "stale-wikis" => ("stale-wikis [--limit N]", "Files with a wiki whose source changed since mark-green."),
        "verify-wikis" => ("verify-wikis [DIR] [--limit N] [--entropy]", "Re-check every Green wiki against its code, table pipes (#188), and cross-wiki duplication; --entropy adds the 6-entropy-vector summary; exit 1 if any fail."),
        "prune-barrels" => ("prune-barrels [DAYS] [--max-age-days N] [--dry-run]", "Delete barrel records older than the age limit; --dry-run only counts them."),
        "cache-status" => ("cache-status", "The cache backend and the mapped file count."),
        "autonomous-status" => ("autonomous-status", "Readiness and scope; exit 2 on a scope error."),
        "metrics-snapshot" => ("metrics-snapshot", "Write health counts to .wikifier_staging/metrics_latest.json and append them to metrics_history.jsonl."),
        "ready" => ("ready [--json]", "One line: 5-state health (UNINDEXED, INDEXING, READY_EMPTY, READY, ERROR), what the map holds, and the call that fixes it."),
        "warm" => ("warm [--background|--async] [--wait-ms N] [--full]", "Fast incremental mtime/git cache refresh, or non-blocking background warm for SessionStart."),
        "list-core-tools" => ("list-core-tools", "The daily core tools and the full MCP tool list."),
        "init" => ("init [DIR] [--layout contained|root] [--no-copy] [--no-gitignore]", "Create the path lists, empty health, pending, library, journal, and index.html in DIR (or --target). A new project keeps them under .wikifier/ (layout contained); a project that already has them in its root keeps that layout. In a git repo, writes untracked state exclusions to .git/info/exclude without modifying .gitignore."),
        "monitor" => ("monitor [--interval SECONDS]", "Repeat check-changes and the modularity pass until stopped. Default interval is health_interval_s from .wikifier/config (30s). Does not run update-maps."),
        "serve" => ("serve [PORT]", "Serve the dashboard and its read-only JSON API on 127.0.0.1 (default port 8787)."),
        "daemon" => ("daemon start|stop|status|run", "Background loop. The cheap health and modularity pass uses health_interval_s (or WIKIFIER_POLL_INTERVAL). update-maps stays on maps_interval_s (or WIKIFIER_DAEMON_MAPS_INTERVAL, default 600s)."),
        "mcp" => ("mcp", "MCP server on stdio. WIKIFIER_TOOLS / WIKIFIER_DISABLE pick its tool groups."),
        "help" => ("help [COMMAND]", "This help, or one command's help."),
        _ => return None,
    })
}

/// `wikifier <command> --help`: print and touch nothing. An unknown command gets the list.
fn print_command_help(command: &str) {
    match command_help(command) {
        Some((usage, about)) => flush_stdout(&format!(
            "wikifier {VERSION}\n\nUsage: wikifier [--target DIR] {usage}\n\n{about}\n"
        )),
        None => print_help(),
    }
}
