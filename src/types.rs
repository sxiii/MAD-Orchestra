//! Structured output contract for every agent run.
//!
//! Agents must answer with JSON matching [`AgentResult`]; the schema is
//! generated from this type via schemars and enforced through the engine's
//! structured-output mode when available.

use serde::{Deserialize, Serialize};

/// A note one agent leaves for another agent (or for the team at large).
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema, PartialEq)]
pub struct Note {
    /// Target role name; empty string means "broadcast to the whole team".
    pub to: String,
    pub body: String,
}

/// A new agent role an existing agent proposed (written to
/// `proposals/<name>.md` for human review; never auto-added to the chain).
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema, PartialEq)]
pub struct ProposedAgent {
    pub name: String,
    pub description: String,
}

/// Typed result every agent must return.
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema, PartialEq)]
pub struct AgentResult {
    /// One-paragraph summary of what this agent did / concluded.
    pub summary: String,
    /// Optional hint for the next agent in the chain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_hint: Option<String>,
    /// Notes for other team members.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<Note>,
    /// Optional score in 0.0..=1.0 (used by the scorer role).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<f64>,
    /// Roles the manager/verifier should skip in the *next* iteration.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skip_next: Vec<String>,
    /// Optional proposal for a brand-new agent role.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub propose_agent: Option<ProposedAgent>,
}

impl AgentResult {
    /// Parse a model reply into an `AgentResult`, tolerating the common
    /// "fenced JSON" wrapping models produce despite schema enforcement.
    pub fn parse(text: &str) -> Result<Self, serde_json::Error> {
        let trimmed = text.trim();
        match serde_json::from_str(trimmed) {
            Ok(v) => Ok(v),
            Err(e) => serde_json::from_str(extract_json_block(trimmed)).map_err(|_| e),
        }
    }
}

/// Extract the first `{...}` balanced JSON object from a string.
fn extract_json_block(s: &str) -> &str {
    let Some(start) = s.find('{') else {
        return s;
    };
    let bytes = s.as_bytes();
    let mut depth = 0u32;
    let mut in_str = false;
    let mut escaped = false;
    for (i, &b) in bytes.iter().enumerate().skip(start) {
        match b {
            _ if escaped => escaped = false,
            b'\\' if in_str => escaped = true,
            b'"' => in_str = !in_str,
            b'{' if !in_str => depth += 1,
            b'}' if !in_str => {
                depth -= 1;
                if depth == 0 {
                    return &s[start..=i];
                }
            }
            _ => {}
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_plain_json() {
        let r = AgentResult::parse(r#"{"summary":"done","score":0.9}"#).unwrap();
        assert_eq!(r.summary, "done");
        assert_eq!(r.score, Some(0.9));
        assert!(r.notes.is_empty());
    }

    #[test]
    fn parses_fenced_json() {
        let r = AgentResult::parse("Here you go:\n```json\n{\"summary\":\"ok\"}\n```").unwrap();
        assert_eq!(r.summary, "ok");
    }

    #[test]
    fn parses_json_with_trailing_text() {
        let r =
            AgentResult::parse(r#"prefix {"summary":"x","notes":[{"to":"","body":"hi"}]} suffix"#)
                .unwrap();
        assert_eq!(r.notes[0].body, "hi");
    }

    #[test]
    fn rejects_garbage() {
        assert!(AgentResult::parse("no json here").is_err());
    }
}
