//! Unambiguous 5-state store/index readiness health model (`HealthState`) and
//! canonical `ReadyEnvelope` JSON serialiser.
//!
//! Strictly distinct from verification `ToolLedgerState` (`PASS`, `FAIL`,
//! `NOT_INSTALLED`, `UNSUPPORTED_ENV`, `NOT_RUN` in `os_tools.rs`): an empty or
//! unindexed store MUST NEVER report `PASS`. `HealthState` describes operational
//! store/index readiness (`UNINDEXED | INDEXING | READY_EMPTY | READY | ERROR`),
//! whereas `ToolLedgerState` is reserved exclusively for executed checks, gates,
//! and binary probes.

use std::fmt;
use std::str::FromStr;

use super::json::JsonValue;

/// Unambiguous 5-state operational health for a tool's store or index.
///
/// Serialises strictly to uppercase tokens:
/// `UNINDEXED`, `INDEXING`, `READY_EMPTY`, `READY`, or `ERROR`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HealthState {
    /// Store or index has not been built yet for the active repository.
    Unindexed,
    /// Store or index is actively building/warming (non-error transient state).
    Indexing,
    /// Store is operational and healthy, but currently holds zero records.
    ReadyEmpty,
    /// Store or index is populated, current, and ready to answer queries.
    Ready,
    /// Health probe or store load failed (corruption, permission, or runtime error).
    Error,
}

impl HealthState {
    /// All five canonical variants in lifecycle order.
    pub const ALL: [HealthState; 5] = [
        HealthState::Unindexed,
        HealthState::Indexing,
        HealthState::ReadyEmpty,
        HealthState::Ready,
        HealthState::Error,
    ];

    /// Canonical uppercase wire representation (`UNINDEXED | INDEXING | READY_EMPTY | READY | ERROR`).
    pub fn as_str(self) -> &'static str {
        match self {
            HealthState::Unindexed => "UNINDEXED",
            HealthState::Indexing => "INDEXING",
            HealthState::ReadyEmpty => "READY_EMPTY",
            HealthState::Ready => "READY",
            HealthState::Error => "ERROR",
        }
    }

    /// Lowercase `state` field equivalent (`unindexed | indexing | ready_empty | ready | error`).
    pub fn as_state_str(self) -> &'static str {
        match self {
            HealthState::Unindexed => "unindexed",
            HealthState::Indexing => "indexing",
            HealthState::ReadyEmpty => "ready_empty",
            HealthState::Ready => "ready",
            HealthState::Error => "error",
        }
    }

    /// Returns `true` when the backend can serve requests (`Ready` or `ReadyEmpty`).
    pub fn is_ready(self) -> bool {
        matches!(self, HealthState::Ready | HealthState::ReadyEmpty)
    }

    /// Returns `true` when the backend is actively warming/indexing (never an error).
    pub fn is_indexing(self) -> bool {
        matches!(self, HealthState::Indexing)
    }

    /// Returns `true` strictly for `HealthState::Error`.
    pub fn is_error(self) -> bool {
        matches!(self, HealthState::Error)
    }

    /// Parses a `HealthState` token (uppercase or lowercase).
    ///
    /// Strictly rejects `ToolLedgerState` tokens (`PASS`, `FAIL`, `NOT_INSTALLED`,
    /// `UNSUPPORTED_ENV`, `NOT_RUN`) so verification outcomes are never conflated
    /// with store readiness.
    pub fn parse(raw: &str) -> Option<HealthState> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "UNINDEXED" => Some(HealthState::Unindexed),
            "INDEXING" => Some(HealthState::Indexing),
            "READY_EMPTY" => Some(HealthState::ReadyEmpty),
            "READY" => Some(HealthState::Ready),
            "ERROR" => Some(HealthState::Error),
            _ => None,
        }
    }
}

impl fmt::Display for HealthState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for HealthState {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if let Some(h) = HealthState::parse(s) {
            return Ok(h);
        }
        let upper = s.trim().to_ascii_uppercase();
        if matches!(
            upper.as_str(),
            "PASS" | "FAIL" | "NOT_INSTALLED" | "UNSUPPORTED_ENV" | "NOT_RUN"
        ) {
            return Err(format!(
                "'{s}' is a ToolLedgerState verification value, not a HealthState (expected UNINDEXED|INDEXING|READY_EMPTY|READY|ERROR)"
            ));
        }
        Err(format!(
            "invalid HealthState '{s}' (expected UNINDEXED|INDEXING|READY_EMPTY|READY|ERROR)"
        ))
    }
}

/// Standard `<tool> ready --json` readiness envelope shared across standalone tools.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadyEnvelope {
    pub tool: String,
    pub version: String,
    pub ready: bool,
    pub health: HealthState,
    pub state: String,
    pub summary: String,
    pub fix: Option<String>,
    pub behind_commits: Option<u64>,
    pub analysed_at: Option<String>,
}

impl ReadyEnvelope {
    /// Constructs a canonical `ReadyEnvelope` with `ready` and default `state`
    /// derived consistently from `health`.
    pub fn new(
        tool: impl Into<String>,
        version: impl Into<String>,
        health: HealthState,
        summary: impl Into<String>,
    ) -> Self {
        Self {
            tool: tool.into(),
            version: version.into(),
            ready: health.is_ready(),
            health,
            state: health.as_state_str().to_string(),
            summary: summary.into(),
            fix: None,
            behind_commits: None,
            analysed_at: None,
        }
    }

    /// Sets a custom lowercase/domain `state` descriptor while keeping canonical `health`.
    pub fn with_state(mut self, state: impl Into<String>) -> Self {
        self.state = state.into();
        self
    }

    /// Attaches a concise 1-line remediation command or hint when not ready.
    pub fn with_fix(mut self, fix: impl Into<String>) -> Self {
        self.fix = Some(fix.into());
        self
    }

    /// Records how many git commits the store or index trails behind `HEAD`.
    pub fn with_behind_commits(mut self, behind: u64) -> Self {
        self.behind_commits = Some(behind);
        self
    }

    /// Records the ISO-8601 / RFC 3339 timestamp of the last completed analysis.
    pub fn with_analysed_at(mut self, timestamp: impl Into<String>) -> Self {
        self.analysed_at = Some(timestamp.into());
        self
    }

    /// Serialises all nine standard fields (`tool`, `version`, `ready`, `health`,
    /// `state`, `summary`, `fix`, `behind_commits`, `analysed_at`) in canonical order.
    pub fn to_json(&self) -> JsonValue {
        let fix_val = match &self.fix {
            Some(f) => JsonValue::Str(f.clone()),
            None => JsonValue::Null,
        };
        let behind_val = match self.behind_commits {
            Some(n) => JsonValue::Int(n.min(i64::MAX as u64) as i64),
            None => JsonValue::Null,
        };
        let analysed_val = match &self.analysed_at {
            Some(ts) => JsonValue::Str(ts.clone()),
            None => JsonValue::Null,
        };
        JsonValue::object(vec![
            ("tool", JsonValue::Str(self.tool.clone())),
            ("version", JsonValue::Str(self.version.clone())),
            ("ready", JsonValue::Bool(self.ready)),
            ("health", JsonValue::Str(self.health.as_str().to_string())),
            ("state", JsonValue::Str(self.state.clone())),
            ("summary", JsonValue::Str(self.summary.clone())),
            ("fix", fix_val),
            ("behind_commits", behind_val),
            ("analysed_at", analysed_val),
        ])
    }

    /// Serialises this envelope to compact RFC 8259 JSON.
    pub fn to_json_string(&self) -> String {
        self.to_json().to_json_string()
    }

    /// Parses a `ReadyEnvelope` back from a `JsonValue::Object`.
    pub fn from_json(val: &JsonValue) -> Result<Self, String> {
        let tool = val
            .get("tool")
            .and_then(JsonValue::as_str)
            .ok_or_else(|| "missing string field 'tool'".to_string())?
            .to_string();
        let version = val
            .get("version")
            .and_then(JsonValue::as_str)
            .ok_or_else(|| "missing string field 'version'".to_string())?
            .to_string();
        let ready = val
            .get("ready")
            .and_then(JsonValue::as_bool)
            .ok_or_else(|| "missing boolean field 'ready'".to_string())?;
        let health_raw = val
            .get("health")
            .and_then(JsonValue::as_str)
            .ok_or_else(|| "missing string field 'health'".to_string())?;
        let health = health_raw.parse::<HealthState>()?;
        let state = val
            .get("state")
            .and_then(JsonValue::as_str)
            .unwrap_or_else(|| health.as_state_str())
            .to_string();
        let summary = val
            .get("summary")
            .and_then(JsonValue::as_str)
            .unwrap_or("")
            .to_string();
        let fix = val
            .get("fix")
            .and_then(JsonValue::as_str)
            .map(str::to_string);
        let behind_commits = val.get("behind_commits").and_then(JsonValue::as_u64);
        let analysed_at = val
            .get("analysed_at")
            .and_then(JsonValue::as_str)
            .map(str::to_string);

        Ok(Self {
            tool,
            version,
            ready,
            health,
            state,
            summary,
            fix,
            behind_commits,
            analysed_at,
        })
    }

    /// Returns `true` when `self.ready` agrees with `self.health.is_ready()`.
    pub fn is_consistent(&self) -> bool {
        self.ready == self.health.is_ready()
    }

    /// Formats a concise single-line human-readable readiness status.
    pub fn to_compact_line(&self) -> String {
        format!(
            "ready: {} (tool={} version={} health={} state={} summary={})",
            self.ready, self.tool, self.version, self.health, self.state, self.summary
        )
    }
}

/// Builds a structured non-error indexing progress JSON envelope for cold-start
/// indexers (`stele`, `wikifier`, `chisel`, `atlas`) when building exceeds `wait_ms`.
pub fn indexing_progress_json(tool: &str, job_id: &str, progress: &str) -> JsonValue {
    JsonValue::object(vec![
        ("status", JsonValue::Str("indexing".to_string())),
        (
            "health",
            JsonValue::Str(HealthState::Indexing.as_str().to_string()),
        ),
        ("tool", JsonValue::Str(tool.to_string())),
        ("job_id", JsonValue::Str(job_id.to_string())),
        ("progress", JsonValue::Str(progress.to_string())),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn health_states_serialize_and_reject_ledger_tokens() {
        assert_eq!(HealthState::Unindexed.as_str(), "UNINDEXED");
        assert_eq!(HealthState::Indexing.as_str(), "INDEXING");
        assert_eq!(HealthState::ReadyEmpty.as_str(), "READY_EMPTY");
        assert_eq!(HealthState::Ready.as_str(), "READY");
        assert_eq!(HealthState::Error.as_str(), "ERROR");

        for forbidden in [
            "PASS",
            "FAIL",
            "NOT_INSTALLED",
            "UNSUPPORTED_ENV",
            "NOT_RUN",
        ] {
            assert!(HealthState::parse(forbidden).is_none());
            let err = forbidden.parse::<HealthState>().unwrap_err();
            assert!(err.contains("ToolLedgerState"), "{err}");
        }
    }

    #[test]
    fn ready_envelope_roundtrips_json() {
        let env = ReadyEnvelope::new("stele", "0.9.0", HealthState::Ready, "4200 symbols")
            .with_behind_commits(2)
            .with_analysed_at("2026-12-25T10:00:00Z")
            .with_fix("stele index --warm");
        let json = env.to_json();
        assert_eq!(
            json.get("health").and_then(JsonValue::as_str),
            Some("READY")
        );
        assert_eq!(
            json.get("behind_commits").and_then(JsonValue::as_u64),
            Some(2)
        );
        let parsed = ReadyEnvelope::from_json(&json).unwrap();
        assert_eq!(parsed, env);
    }
}
