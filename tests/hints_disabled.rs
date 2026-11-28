//! C3 in its own process (it sets environment variables): a hint never names a tool that is
//! switched off, and gives the command line form instead.

use wikifier::hints;

#[test]
fn a_switched_off_tool_is_never_named() {
    std::env::set_var("MEM_HARNESS", "1");
    std::env::set_var("MEM_HARNESS_TOOL_PREFIX", "wikifier_");
    std::env::set_var("WIKIFIER_DISABLE", "notes,cycles");
    std::env::remove_var("WIKIFIER_TOOLS");
    wikifier::mcp::configure().unwrap();

    // Tools that are on carry the prefix.
    assert_eq!(
        hints::name("list_paths", "wikifier list-paths"),
        "wikifier_list_paths"
    );
    assert_eq!(
        hints::call(
            "update_maps",
            "{\"add_uncovered\":true}",
            "wikifier update-maps"
        ),
        "wikifier_update_maps {\"add_uncovered\":true}"
    );
    // Tools that are off are replaced by the command line form, for every group switched off.
    for (tool, cli) in [
        ("record_changes", "wikifier record-changes"),
        ("record_deletion", "wikifier record-deletion"),
        ("why_file", "wikifier why-file"),
        ("get_cycles", "wikifier cycles"),
    ] {
        assert!(!hints::available(tool), "{tool}");
        assert_eq!(hints::name(tool, cli), cli);
        assert_eq!(hints::call(tool, "", cli), format!("`{cli}`"));
    }

    // The reply that names them: why_file's note, run through the library.
    let dir = std::env::temp_dir().join(format!("wk-hints-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/a.py"), "x = 1\n").unwrap();
    std::fs::write(dir.join("map_paths.txt"), "src/\n").unwrap();
    let reply = wikifier::api::dispatch(
        "why_file",
        &dir,
        &["src/a.py".to_string()],
        &std::collections::BTreeMap::new(),
    );
    let note = reply.get("note").and_then(|n| n.as_str()).unwrap_or("");
    assert!(note.contains("`wikifier record-changes"), "{note}");
    assert!(!note.contains("wikifier_record_changes"), "{note}");
    let _ = std::fs::remove_dir_all(&dir);
}
