//! Where a project's Wikifier state lives.
//!
//! Two layouts:
//! - `root` (every project set up before this layout existed, and any project without
//!   `.wikifier/layout`): health, pending list, library, journal, scope lists and
//!   `index.html` sit in the project root, the cache in `.wikifier_staging/`.
//! - `contained` (what `init` writes for a new project): the same files under `.wikifier/`,
//!   the cache in `.wikifier/staging/`. The project root gets nothing but `.wikifier/` and the
//!   per-file `*.wiki.md` notes, which stay beside their sources in both layouts.
//!
//! The layout is the file `.wikifier/layout`: its first line `contained` selects the
//! contained layout. Nothing else is detected at run time, so a project that already has its
//! files in the root keeps working unchanged. `init` picks the layout once (see
//! [`init_choice`]).
//!
//! [`ensure_gitignore`] registers untracked Wikifier state in `.git/info/exclude`
//! (never modifying `.gitignore`), so `init` and refreshes leave `git status` clean.
//! Any file a project tracks in git stays tracked.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::jsonutil::Json;

/// The state directory in the contained layout. It exists in both layouts: `init` keeps
/// `.wikifier/config` and the version marker there.
pub(crate) const STATE_DIR: &str = ".wikifier";
/// The layout file, relative to the project root.
pub(crate) const LAYOUT_FILE: &str = ".wikifier/layout";
/// The cache and lock directory of the root layout.
pub(crate) const ROOT_STAGING: &str = ".wikifier_staging";
/// The cache and lock directory of the contained layout.
pub(crate) const CONTAINED_STAGING: &str = ".wikifier/staging";

/// Top-level names that move under `.wikifier/` in the contained layout.
pub(crate) const RELOCATED: &[&str] = &[
    "file_health.json",
    "file_health.md",
    "library.md",
    "pending_updates.md",
    "map_paths.txt",
    "monitored_paths.txt",
    "exclude_patterns.txt",
    "journal",
    "Logged_issues",
    "index.html",
];

/// Root-layout files that show a project already has Wikifier state in its root. A bare
/// `.wikifier_staging/` (a cache from a command run before `init`) does not count.
const ROOT_MARKERS: &[&str] = &[
    "file_health.json",
    "file_health.md",
    "library.md",
    "pending_updates.md",
    "map_paths.txt",
    "monitored_paths.txt",
    "journal",
];

/// The layout file is read at most once a second per root. Many path lookups run per
/// command (the cache path is built per file), and a layout only changes when `init` runs.
const TTL: Duration = Duration::from_secs(1);

static SEEN: Mutex<Option<HashMap<PathBuf, (bool, Instant)>>> = Mutex::new(None);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Layout {
    Root,
    Contained,
}

impl Layout {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Layout::Root => "root",
            Layout::Contained => "contained",
        }
    }

    pub(crate) fn parse(text: &str) -> Option<Layout> {
        match text.trim() {
            "root" => Some(Layout::Root),
            "contained" => Some(Layout::Contained),
            _ => None,
        }
    }
}

/// True when `root` uses the contained layout.
pub(crate) fn contained(root: &Path) -> bool {
    let now = Instant::now();
    if let Ok(guard) = SEEN.lock() {
        if let Some((value, at)) = guard.as_ref().and_then(|m| m.get(root)) {
            if now.duration_since(*at) < TTL {
                return *value;
            }
        }
    }
    let value = read_layout(root) == Some(Layout::Contained);
    if let Ok(mut guard) = SEEN.lock() {
        guard
            .get_or_insert_with(HashMap::new)
            .insert(root.to_path_buf(), (value, now));
    }
    value
}

/// The layout `root` uses now.
pub(crate) fn of(root: &Path) -> Layout {
    if contained(root) {
        Layout::Contained
    } else {
        Layout::Root
    }
}

fn read_layout(root: &Path) -> Option<Layout> {
    let text = fs::read_to_string(root.join(LAYOUT_FILE)).ok()?;
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with('#'))
        .and_then(Layout::parse)
}

/// Forget the cached answer for `root` (after `init` wrote the layout file).
pub(crate) fn forget(root: &Path) {
    if let Ok(mut guard) = SEEN.lock() {
        if let Some(map) = guard.as_mut() {
            map.remove(root);
        }
    }
}

fn first_component(rel: &str) -> &str {
    rel.split('/').next().unwrap_or(rel)
}

/// True when `rel`'s first component is a file or directory the contained layout moves.
pub(crate) fn is_relocated(rel: &str) -> bool {
    RELOCATED.contains(&first_component(rel))
}

/// `rel` (a root-level state name such as `file_health.md` or `journal/2026/11/21.md`)
/// under `base`, placed by `contained`.
pub(crate) fn join(base: &Path, contained: bool, rel: &str) -> PathBuf {
    if contained && is_relocated(rel) {
        base.join(STATE_DIR).join(rel)
    } else {
        base.join(rel)
    }
}

/// Where `rel` lives in `root`. Names that the layout does not move (wikis, `.wikifier/config`,
/// sources) come back as `root/rel`.
pub(crate) fn path(root: &Path, rel: &str) -> PathBuf {
    if !is_relocated(rel) {
        return root.join(rel);
    }
    join(root, contained(root), rel)
}

/// `rel` as the project sees it: `.wikifier/file_health.md` in the contained layout, else
/// `file_health.md`. For messages and replies.
pub(crate) fn display(root: &Path, rel: &str) -> String {
    if is_relocated(rel) && contained(root) {
        format!("{STATE_DIR}/{rel}")
    } else {
        rel.to_string()
    }
}

/// The cache, lock and daemon directory for `root`.
pub(crate) fn staging(root: &Path) -> PathBuf {
    staging_for(root, contained(root))
}

pub(crate) fn staging_for(root: &Path, contained: bool) -> PathBuf {
    if contained {
        root.join(CONTAINED_STAGING)
    } else {
        root.join(ROOT_STAGING)
    }
}

/// True when `root` already keeps Wikifier files in its root (an existing project).
pub(crate) fn has_root_state(root: &Path) -> bool {
    ROOT_MARKERS.iter().any(|name| root.join(name).exists())
}

/// True when the project has opted in to Wikifier's documents: files in its root, or a
/// `.wikifier/` folder (`init`, the contained layout). A lookup writes documents only here.
pub(crate) fn opted_in(root: &Path) -> bool {
    has_root_state(root) || root.join(STATE_DIR).exists()
}

/// What `init` should use. An explicit `requested` layout wins for a project with no state
/// yet. A project that already has root-layout files keeps the root layout: asking it for the
/// contained layout is an error, because `init` does not move files.
pub(crate) fn init_choice(root: &Path, requested: Option<Layout>) -> Result<Layout, String> {
    if let Some(current) = read_layout(root) {
        return match requested {
            Some(want) if want != current => Err(format!(
                "this project already uses the {} layout ({LAYOUT_FILE}); init does not move files",
                current.name()
            )),
            _ => Ok(current),
        };
    }
    if has_root_state(root) {
        return match requested {
            Some(Layout::Contained) => Err(
                "this project already keeps Wikifier files in its root (file_health.md, map_paths.txt, ...); \
                 init does not move them. Run init without --layout to keep the root layout"
                    .to_string(),
            ),
            _ => Ok(Layout::Root),
        };
    }
    Ok(requested.unwrap_or(Layout::Contained))
}

/// Write `.wikifier/layout` for the contained layout. The root layout writes no file, so a
/// project set up by an older `init` and one set up by this one look the same.
pub(crate) fn write_layout(root: &Path, layout: Layout) -> Result<bool, String> {
    let path = root.join(LAYOUT_FILE);
    let result = if layout == Layout::Contained && !path.is_file() {
        crate::confinement::confined_write(
            root,
            &path,
            b"contained\n\
             # Wikifier keeps its state (health, pending, library, journal, scope lists, cache)\n\
             # in this directory. Removing this file points Wikifier back at the project root.\n",
        )?;
        Ok(true)
    } else {
        Ok(false)
    };
    forget(root);
    result
}

/// What `init` and refreshes exclude in `.git/info/exclude`, anchored to the project root.
///
/// - In the `contained` layout, `/.wikifier/` covers every generated and state file under
///   `.wikifier/` so `git status` stays clean (files explicitly tracked with `git add -f`
///   remain tracked).
/// - In the `root` layout, every untracked generated/state file is listed; `index.html` is
///   only included when it matches the dashboard Wikifier writes.
fn gitignore_candidates(root: &Path, dashboard: &str) -> Vec<String> {
    if contained(root) {
        return vec!["/.wikifier/".to_string()];
    }
    let mut out = vec!["/.wikifier/".to_string(), "/.wikifier_staging/".to_string()];
    for name in RELOCATED {
        let path = root.join(name);
        let generated = matches!(
            *name,
            "file_health.json"
                | "file_health.md"
                | "library.md"
                | "pending_updates.md"
                | "journal"
        );
        if !path.exists() && !generated {
            continue;
        }
        // A root index.html is ignored only when it is the dashboard init wrote.
        if *name == "index.html"
            && fs::read_to_string(&path)
                .map(|t| t != dashboard)
                .unwrap_or(true)
        {
            continue;
        }
        if path.is_dir() || *name == "journal" {
            out.push(format!("/{name}/"));
        } else {
            out.push(format!("/{name}"));
        }
    }
    out
}

const GITIGNORE_BEGIN: &str = "# >>> wikifier state (added by `wikifier init`)";
const GITIGNORE_END: &str = "# <<< wikifier state";

fn git_lines(root: &Path, args: &[&str]) -> Option<Vec<String>> {
    let out = crate::proc::git_command(root)
        .args(args)
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    // check-ignore exits 1 when nothing is ignored; its stdout is still the answer.
    if !out.status.success() && out.status.code() != Some(1) {
        return None;
    }
    Some(
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect(),
    )
}

fn git_info_exclude_path(root: &Path) -> Option<PathBuf> {
    let common = git_lines(root, &["rev-parse", "--git-common-dir"])?
        .into_iter()
        .next()?;
    let common_path = PathBuf::from(&common);
    let git_dir = if common_path.is_absolute() {
        common_path
    } else {
        root.join(common_path)
    };
    Some(git_dir.join("info").join("exclude"))
}

/// True when git tracks any of Wikifier's generated map/health documents in `root`.
/// A read-only lookup skips rewriting tracked documents so it never dirties `git status`.
pub(crate) fn has_tracked_docs(root: &Path) -> bool {
    let names = [
        display(root, "library.md"),
        display(root, "file_health.md"),
        display(root, "file_health.json"),
    ];
    let mut args = vec!["ls-files", "--"];
    args.extend(names.iter().map(String::as_str));
    git_lines(root, &args).is_some_and(|lines| !lines.is_empty())
}

/// Register untracked Wikifier state paths in `.git/info/exclude` for a git work tree,
/// leaving `.gitignore` untouched and `git status` clean in both layouts.
/// If a marked block is already present and new untracked state files appear (e.g. on
/// upgrade or after `update-maps`), missing entries are appended inside the block.
pub(crate) fn ensure_gitignore(root: &Path, dashboard: &str) -> Json {
    let inside = git_lines(root, &["rev-parse", "--is-inside-work-tree"]);
    if inside
        .as_deref()
        .and_then(|l| l.first())
        .map(String::as_str)
        != Some("true")
    {
        return Json::String("not_a_git_repo".into());
    }
    let Some(path) = git_info_exclude_path(root) else {
        return Json::String("not_a_git_repo".into());
    };
    let display_file = ".git/info/exclude";
    let existing = fs::read_to_string(&path).unwrap_or_default();
    let has_block = existing.lines().any(|l| l.trim() == GITIGNORE_BEGIN);
    let candidates = gitignore_candidates(root, dashboard);
    let bare: Vec<String> = candidates
        .iter()
        .map(|c| c.trim_start_matches('/').to_string())
        .collect();
    let mut args = vec!["ls-files", "--"];
    args.extend(bare.iter().map(|s| s.trim_end_matches('/')));
    let tracked = git_lines(root, &args).unwrap_or_default();
    let mut args = vec!["check-ignore", "--"];
    args.extend(bare.iter().map(String::as_str));
    let ignored = git_lines(root, &args).unwrap_or_default();
    let wanted: Vec<&String> = candidates
        .iter()
        .zip(bare.iter())
        .filter(|(_, b)| {
            let plain = b.trim_end_matches('/');
            let is_tracked = tracked
                .iter()
                .any(|t| t == plain || t.starts_with(&format!("{plain}/")));
            let is_ignored = ignored.iter().any(|i| i.trim_end_matches('/') == plain);
            !is_tracked && !is_ignored
        })
        .map(|(c, _)| c)
        .collect();
    if wanted.is_empty() {
        return Json::String(
            if has_block {
                "block_present"
            } else {
                "already_ignored"
            }
            .into(),
        );
    }
    if crate::root_guard::is_symlink_or_junction(&path, None) {
        return Json::String("write_failed".into());
    }
    if let Some(parent) = path.parent() {
        if crate::root_guard::is_symlink_or_junction(parent, None) {
            return Json::String("write_failed".into());
        }
        if parent
            .parent()
            .is_some_and(|gp| crate::root_guard::is_symlink_or_junction(gp, None))
        {
            return Json::String("write_failed".into());
        }
        if fs::create_dir_all(parent).is_err() {
            return Json::String("write_failed".into());
        }
    }
    let text = if has_block && existing.contains(GITIGNORE_END) {
        let mut insert = String::new();
        for line in &wanted {
            insert.push_str(line);
            insert.push('\n');
        }
        existing.replacen(GITIGNORE_END, &format!("{insert}{GITIGNORE_END}"), 1)
    } else {
        let mut text = existing.clone();
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(GITIGNORE_BEGIN);
        text.push('\n');
        for line in &wanted {
            text.push_str(line);
            text.push('\n');
        }
        text.push_str(GITIGNORE_END);
        text.push('\n');
        text
    };
    if fs::write(&path, text).is_err() {
        return Json::String("write_failed".into());
    }
    Json::obj(vec![
        (
            "added",
            Json::Array(wanted.into_iter().cloned().map(Json::String).collect()),
        ),
        ("file", Json::String(display_file.into())),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "wk_layout_{name}_{}_{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn without_a_layout_file_every_name_stays_in_the_root() {
        let root = scratch("plain");
        assert!(!contained(&root));
        assert_eq!(path(&root, "file_health.md"), root.join("file_health.md"));
        assert_eq!(staging(&root), root.join(".wikifier_staging"));
        assert_eq!(display(&root, "library.md"), "library.md");
    }

    #[test]
    fn the_contained_layout_moves_state_but_not_wikis_or_config() {
        let root = scratch("contained");
        write_layout(&root, Layout::Contained).unwrap();
        assert!(contained(&root));
        assert_eq!(
            path(&root, "journal/2026/11/21.md"),
            root.join(".wikifier/journal/2026/11/21.md")
        );
        assert_eq!(path(&root, "index.html"), root.join(".wikifier/index.html"));
        assert_eq!(
            path(&root, "src/a.rs.wiki.md"),
            root.join("src/a.rs.wiki.md")
        );
        assert_eq!(
            path(&root, ".wikifier/config"),
            root.join(".wikifier/config")
        );
        assert_eq!(staging(&root), root.join(".wikifier/staging"));
        assert_eq!(display(&root, "library.md"), ".wikifier/library.md");
    }

    #[test]
    fn init_keeps_an_existing_root_layout() {
        let root = scratch("existing");
        fs::write(root.join("file_health.md"), "# x\n").unwrap();
        assert_eq!(init_choice(&root, None).unwrap(), Layout::Root);
        assert!(init_choice(&root, Some(Layout::Contained)).is_err());
        let fresh = scratch("fresh");
        assert_eq!(init_choice(&fresh, None).unwrap(), Layout::Contained);
        assert_eq!(
            init_choice(&fresh, Some(Layout::Root)).unwrap(),
            Layout::Root
        );
        // A cache left by a command run before init does not make a project "existing".
        fs::create_dir_all(fresh.join(".wikifier_staging")).unwrap();
        assert_eq!(init_choice(&fresh, None).unwrap(), Layout::Contained);
    }
}
