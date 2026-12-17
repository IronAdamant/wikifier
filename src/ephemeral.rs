//! In-memory lookup map for repositories that have not opted in to Wikifier.
//!
//! When a project has no Wikifier documents or state (`.wikifier/`, `map_paths.txt`,
//! `file_health.*`, `library.md`, `journal/`, etc.) and no pre-existing cache, read
//! lookups compute the dependency graph purely in memory via [`crate::parse::analyze_files`]
//! so they create zero files or directories in the repository (`#153`).

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::cache::{self, DependencyView, InternalEdge};
use crate::hints;
use crate::jsonutil::Json;
use crate::parse::FileFacts;
use crate::scope::{self, Scope};

/// True when `root` has neither opted in to Wikifier state nor a pre-existing disk cache.
pub(crate) fn is_unopted_empty(root: &Path) -> bool {
    !crate::layout::opted_in(root)
        && !crate::worktree::is_overlay(root)
        && cache::all_paths(root).is_empty()
}

pub(crate) struct EphemeralMap {
    pub paths: Vec<String>,
    pub edges: BTreeSet<(String, String)>,
    pub facts: BTreeMap<String, FileFacts>,
}

fn scope_phrase(scope: &Scope) -> String {
    if scope.full_tree || scope.prefixes.is_empty() {
        "whole tree".to_string()
    } else {
        scope.prefixes.join(", ")
    }
}

fn map_unavailable(root: &Path, why: &str) -> Json {
    Json::obj(vec![
        ("success", Json::Bool(false)),
        (
            "error",
            Json::String(format!(
                "There is no map of {} yet and building it failed: {why}. Fix the scope in map_paths.txt, then call {}.",
                root.display(),
                hints::call("update_maps", "", "wikifier update-maps")
            )),
        ),
        ("error_type", Json::String("MapUnavailable".into())),
    ])
}

fn empty_map(root: &Path, scope: &Scope) -> Json {
    Json::obj(vec![
        ("success", Json::Bool(false)),
        (
            "error",
            Json::String(format!(
                "The map of {} holds no files after a build (scope: {}). Put the source folders in map_paths.txt, then call {}.",
                root.display(),
                scope_phrase(scope),
                hints::call("update_maps", "", "wikifier update-maps")
            )),
        ),
        ("error_type", Json::String("EmptyMap".into())),
    ])
}

fn collect_scoped(root: &Path) -> Result<(Scope, Vec<std::path::PathBuf>), Json> {
    let scope = scope::detect(root);
    if scope.container {
        return Err(Json::obj(vec![
            ("success", Json::Bool(false)),
            ("error", Json::String(scope::container_note(root, &scope))),
            ("error_type", Json::String("NotOneProject".into())),
        ]));
    }
    if !scope.missing_dirs.is_empty() {
        return Err(map_unavailable(
            root,
            &format!("missing map directory: {}", scope.missing_dirs.join(", ")),
        ));
    }
    let files = scope::collect(root, &scope).map_err(|e| map_unavailable(root, &e))?;
    if files.is_empty() {
        return Err(empty_map(root, &scope));
    }
    Ok((scope, files))
}

/// Collect scoped relative paths without writing any cache or state files.
pub(crate) fn collect_paths(root: &Path) -> Result<Vec<String>, Json> {
    let (_scope, files) = collect_scoped(root)?;
    let mut paths: Vec<String> = files.iter().map(|p| scope::rel_of(root, p)).collect();
    paths.sort();
    paths.dedup();
    Ok(paths)
}

impl EphemeralMap {
    /// Analyze scoped source files purely in memory with zero disk writes.
    pub(crate) fn build(root: &Path) -> Result<Self, Json> {
        let (_scope, files) = collect_scoped(root)?;
        let mut paths: Vec<String> = files.iter().map(|p| scope::rel_of(root, p)).collect();
        paths.sort();
        paths.dedup();
        let analysis = crate::parse::analyze_files(root, &files);
        let mut edges = BTreeSet::new();
        for (src, fact) in &analysis.facts {
            for dst in &fact.dsts {
                if dst != src {
                    edges.insert((src.clone(), dst.clone()));
                }
            }
        }
        Ok(EphemeralMap {
            paths,
            edges,
            facts: analysis.facts,
        })
    }

    pub(crate) fn contains(&self, rel: &str) -> bool {
        self.paths.binary_search_by(|p| p.as_str().cmp(rel)).is_ok()
    }

    pub(crate) fn len(&self) -> usize {
        self.paths.len()
    }

    pub(crate) fn dependents(&self, rel: &str) -> Vec<String> {
        let mut srcs: Vec<String> = self
            .facts
            .iter()
            .filter(|(src, fact)| src.as_str() != rel && fact.dsts.contains(rel))
            .map(|(src, _)| src.clone())
            .collect();
        srcs.sort();
        srcs.dedup();
        srcs
    }

    pub(crate) fn dependencies(&self, rel: &str) -> Vec<String> {
        let mut dsts: Vec<String> = self
            .facts
            .get(rel)
            .map(|fact| fact.dsts.iter().cloned().collect())
            .unwrap_or_default();
        dsts.sort();
        dsts.dedup();
        dsts
    }

    pub(crate) fn internal_edges(&self, rel: &str) -> Vec<InternalEdge> {
        let mut edges: Vec<InternalEdge> = self
            .facts
            .get(rel)
            .map(|fact| {
                fact.internal
                    .iter()
                    .map(|edge| InternalEdge {
                        path: edge.dst.clone(),
                        line: edge.line,
                        names: edge.names.clone(),
                        conditional: edge.conditional,
                        dynamic: edge.dynamic,
                        via_barrel: edge.via_barrel,
                    })
                    .collect()
            })
            .unwrap_or_default();
        edges.sort_by(|a, b| a.path.cmp(&b.path).then_with(|| a.line.cmp(&b.line)));
        edges
    }

    pub(crate) fn dependency_view(&self, rel: &str) -> DependencyView {
        let internal = self.internal_edges(rel);
        let mut external = self
            .facts
            .get(rel)
            .map(|fact| fact.external.clone())
            .unwrap_or_default();
        external.sort();
        external.dedup();
        let unresolved = self
            .facts
            .get(rel)
            .map(|fact| fact.unresolved.clone())
            .unwrap_or_default();
        DependencyView {
            internal,
            external,
            unresolved,
        }
    }

    pub(crate) fn edge_meta<'a>(
        &self,
        files: impl Iterator<Item = &'a String>,
    ) -> BTreeMap<(String, String), InternalEdge> {
        let mut out = BTreeMap::new();
        let files: BTreeSet<&String> = files.collect();
        for rel in files {
            for edge in self.internal_edges(rel) {
                out.insert((rel.clone(), edge.path.clone()), edge);
            }
        }
        out
    }
}
