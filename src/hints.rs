//! Ready-made next calls named the way this session sees them.
//!
//! An answer that says "call X" must name a tool the agent can reach. Behind Mem-Harness
//! (`MEM_HARNESS=1`) a tool `X` is seen as `$MEM_HARNESS_TOOL_PREFIX` + `X`; a tool switched
//! off by `WIKIFIER_DISABLE` / `WIKIFIER_TOOLS` / the AGENTS.md block is never named, and the
//! command line form is given instead. Plain CLI use always gets the command line form.

use std::sync::atomic::{AtomicBool, Ordering};

static MCP_SERVER: AtomicBool = AtomicBool::new(false);

/// Called once by the MCP server: its hints name tools, not shell commands.
pub fn set_mcp_server() {
    MCP_SERVER.store(true, Ordering::Release);
}

fn env_nonempty(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|v| !v.trim().is_empty())
}

/// True when the reader reaches tools by name (an MCP server, or a command run by the harness).
pub fn names_tools() -> bool {
    MCP_SERVER.load(Ordering::Acquire) || env_nonempty("MEM_HARNESS").is_some()
}

/// `args` is the JSON object of arguments (or empty). `cli` is the command line form, used
/// when the reader does not name tools or the tool is switched off.
pub fn call(tool: &str, args: &str, cli: &str) -> String {
    if !names_tools() || !crate::mcp::active().allows(tool) {
        return format!("`{cli}`");
    }
    let prefix = env_nonempty("MEM_HARNESS_TOOL_PREFIX").unwrap_or_default();
    if args.is_empty() {
        format!("{prefix}{tool}")
    } else {
        format!("{prefix}{tool} {args}")
    }
}

/// True when the reader may call `tool`: no harness or server context, or the tool is on.
pub fn available(tool: &str) -> bool {
    !names_tools() || crate::mcp::active().allows(tool)
}

/// `tool` as the reader sees it (harness prefix applied), or its command line form when the
/// tool is switched off. For a short mention inside a sentence.
pub fn name(tool: &str, cli: &str) -> String {
    if !available(tool) {
        return cli.to_string();
    }
    if names_tools() {
        let prefix = env_nonempty("MEM_HARNESS_TOOL_PREFIX").unwrap_or_default();
        return format!("{prefix}{tool}");
    }
    tool.to_string()
}
