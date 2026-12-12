//! Context builder: renders a fresh prompt for each agent run from its
//! AGENT.md, selected variant, team roster, DB notes, and pipeline state.
//! Context is stateless by design — nothing carries over except what is
//! explicitly rebuilt from the database.

use anyhow::Result;
use tera::Tera;

use crate::config::{AgentStore, ContextConfig};
use crate::db::Db;

const TEMPLATE: &str = "\
You are the {{ role }} agent on a software team, working in a sequential pipeline.

# Your role
{{ description }}
{%- if variant_text %}

# Your behavior for this project ({{ variant }})
{{ variant_text }}
{%- endif %}

# Team roster
{%- for entry in roster %}
- {{ entry[0] }}: {{ entry[1] }}
{%- endfor %}

# Notes for you
{%- if notes|length > 0 %}
{%- for n in notes %}
- [{{ n.from_role }} @ iter {{ n.iteration }}] {{ n.body }}
{%- endfor %}
{%- else %}
(no notes)
{%- endif %}

# Current pipeline state
{%- if state|length > 0 %}
{%- for entry in state %}
- {{ entry.role }}: {{ entry.summary }}
{%- endfor %}
{%- else %}
(first run — no prior state)
{%- endif %}

Respond with a single JSON object matching the required schema:
summary, optional next_hint, notes[{to,body}], optional score, optional skip_next.
";

/// Truncate to `max` chars on a char boundary, appending an ellipsis.
fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let cut: String = s.chars().take(max.saturating_sub(1)).collect();
    format!("{cut}…")
}

fn note_value(from: &str, iteration: u32, body: &str) -> tera::Value {
    let mut m = tera::Map::new();
    m.insert("from_role".into(), tera::Value::from(from));
    m.insert("iteration".into(), tera::Value::from(iteration));
    m.insert("body".into(), tera::Value::from(body));
    tera::Value::Object(m)
}

fn state_value(role: &str, summary: &str) -> tera::Value {
    let mut m = tera::Map::new();
    m.insert("role".into(), tera::Value::from(role));
    m.insert("summary".into(), tera::Value::from(summary));
    tera::Value::Object(m)
}

pub struct ContextBuilder {
    tera: Tera,
}

impl Default for ContextBuilder {
    fn default() -> Self {
        let mut tera = Tera::default();
        tera.add_raw_template("agent", TEMPLATE)
            .expect("valid template");
        Self { tera }
    }
}

impl ContextBuilder {
    /// Build the system+user prompt pair for one agent run, trimming notes
    /// and state to the configured context budget.
    pub fn build(
        &self,
        store: &AgentStore,
        db: &Db,
        cfg: &ContextConfig,
        role: &str,
        iteration: u32,
        note_limit: usize,
    ) -> Result<(String, String)> {
        let agent = store
            .get(role)
            .ok_or_else(|| anyhow::anyhow!("unknown agent `{role}`"))?;
        let mut state = db.latest_state()?;
        // Budget: keep only the newest state entries.
        if state.len() > cfg.state_max_entries {
            let drop = state.len() - cfg.state_max_entries;
            state.drain(..drop);
        }
        let state: Vec<(String, String)> = state
            .into_iter()
            .map(|(r, s)| (r, truncate(&s, cfg.state_max_chars)))
            .collect();
        let roster = store.roster();
        let mut notes = db.notes_for(role, iteration, note_limit, cfg.note_ttl_iterations)?;
        // Note dedup: identical (recipient, body) notes repeated across
        // iterations are collapsed to their newest instance — repeats burn
        // context budget without adding information. Scan newest-first and
        // keep the first copy of each key, then restore chronological order.
        {
            let mut seen: std::collections::HashSet<(String, String)> =
                std::collections::HashSet::new();
            let mut kept: Vec<_> = notes
                .drain(..)
                .rev()
                .filter(|n| seen.insert((n.to_role.clone(), n.body.clone())))
                .collect();
            kept.reverse();
            notes = kept;
        }
        let mut ctx = tera::Context::new();
        ctx.insert("role", &role.to_string());
        ctx.insert("description", &agent.description.trim().to_string());
        ctx.insert(
            "variant",
            &agent.variant.clone().unwrap_or_else(|| "base".into()),
        );
        ctx.insert(
            "variant_text",
            &agent.variant_text.clone().unwrap_or_default(),
        );
        ctx.insert("roster", &roster);
        ctx.insert(
            "notes",
            &notes
                .iter()
                .map(|n| {
                    note_value(
                        &n.from_role,
                        n.iteration,
                        &truncate(&n.body, cfg.note_max_chars),
                    )
                })
                .collect::<Vec<_>>(),
        );
        ctx.insert(
            "state",
            &state
                .iter()
                .map(|(r, s)| state_value(r, s))
                .collect::<Vec<_>>(),
        );
        let system = self.tera.render("agent", &ctx)?;
        Ok((
            system,
            format!("Run your {role} stage for iteration {iteration}."),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ProjectConfig;
    use crate::types::Note;

    fn fixture() -> (tempfile_dir::Dir, AgentStore, Db) {
        let dir = tempfile_dir::Dir::new("ctx");
        std::fs::create_dir_all(dir.path().join("agents/manager/variants")).unwrap();
        std::fs::write(
            dir.path().join("agents/manager/AGENT.md"),
            "Manager role.\nCoordinates the team.",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("agents/manager/variants/friendly.md"),
            "Be warm.",
        )
        .unwrap();
        let cfg: ProjectConfig = toml::from_str(
            r#"
[model]
base_url = "u"
model = "m"
[chain]
stages = ["manager"]
[agents.manager]
variant = "friendly"
"#,
        )
        .unwrap();
        let store = AgentStore::load(&dir.path().join("agents"), &cfg).unwrap();
        let db = Db::open_memory().unwrap();
        (dir, store, db)
    }

    mod tempfile_dir {
        pub struct Dir(std::path::PathBuf);
        impl Dir {
            pub fn new(tag: &str) -> Self {
                let p = std::env::temp_dir().join(format!(
                    "mad-{tag}-{}-{}",
                    std::process::id(),
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap()
                        .as_nanos()
                ));
                std::fs::create_dir_all(&p).unwrap();
                Self(p)
            }
            pub fn path(&self) -> &std::path::Path {
                &self.0
            }
        }
        impl Drop for Dir {
            fn drop(&mut self) {
                std::fs::remove_dir_all(&self.0).ok();
            }
        }
    }

    #[test]
    fn renders_role_variant_roster_and_notes() {
        let (_dir, store, db) = fixture();
        db.insert_notes(
            1,
            "tester",
            &[Note {
                to: "manager".into(),
                body: "flaky test".into(),
            }],
        )
        .unwrap();
        let cb = ContextBuilder::default();
        let (system, user) = cb
            .build(&store, &db, &ContextConfig::default(), "manager", 1, 10)
            .unwrap();
        assert!(system.contains("Manager role."));
        assert!(system.contains("Be warm."));
        assert!(system.contains("[tester @ iter 1] flaky test"));
        assert!(user.contains("iteration 1"));
    }

    #[test]
    fn first_run_has_empty_state() {
        let (_dir, store, db) = fixture();
        let cb = ContextBuilder::default();
        let (system, _) = cb
            .build(&store, &db, &ContextConfig::default(), "manager", 1, 10)
            .unwrap();
        assert!(system.contains("first run"));
    }

    #[test]
    fn budget_truncates_notes_and_state() {
        let (_dir, store, db) = fixture();
        db.insert_notes(
            1,
            "tester",
            &[Note {
                to: "manager".into(),
                body: "x".repeat(1000),
            }],
        )
        .unwrap();
        db.insert_run(
            1,
            0,
            "manager",
            None,
            Ok(&crate::types::AgentResult {
                summary: "y".repeat(800),
                next_hint: None,
                notes: vec![],
                score: None,
                skip_next: vec![],
                propose_agent: None,
            }),
            None,
        )
        .unwrap();
        let cfg = ContextConfig {
            note_max_chars: 50,
            state_max_chars: 40,
            state_max_entries: 5,
            note_ttl_iterations: None,
        };
        let cb = ContextBuilder::default();
        let (system, _) = cb.build(&store, &db, &cfg, "manager", 1, 10).unwrap();
        assert!(system.contains('…'));
        assert!(!system.contains(&"x".repeat(51)));
    }

    #[test]
    fn note_ttl_excludes_stale_notes() {
        let (_dir, store, db) = fixture();
        for (iter, body) in [(1, "ancient"), (5, "recent")] {
            db.insert_notes(
                iter,
                "tester",
                &[Note {
                    to: "manager".into(),
                    body: body.into(),
                }],
            )
            .unwrap();
        }
        let cfg = ContextConfig {
            note_ttl_iterations: Some(2),
            ..ContextConfig::default()
        };
        let cb = ContextBuilder::default();
        let (system, _) = cb.build(&store, &db, &cfg, "manager", 5, 10).unwrap();
        assert!(system.contains("[tester @ iter 5] recent"));
        assert!(!system.contains("ancient"));
    }

    #[test]
    fn duplicate_notes_collapse_to_newest() {
        let (_dir, store, db) = fixture();
        for (iter, from) in [(1, "tester"), (3, "manager")] {
            db.insert_notes(
                iter,
                from,
                &[Note {
                    to: "manager".into(),
                    body: "same advice".into(),
                }],
            )
            .unwrap();
        }
        let cb = ContextBuilder::default();
        let (system, _) = cb
            .build(&store, &db, &ContextConfig::default(), "manager", 3, 10)
            .unwrap();
        assert_eq!(system.matches("same advice").count(), 1);
        assert!(system.contains("[manager @ iter 3] same advice"));
        assert!(!system.contains("[tester @ iter 1] same advice"));
        // Distinct bodies are unaffected.
        db.insert_notes(
            3,
            "tester",
            &[Note {
                to: "manager".into(),
                body: "other advice".into(),
            }],
        )
        .unwrap();
        let (system, _) = cb
            .build(&store, &db, &ContextConfig::default(), "manager", 3, 10)
            .unwrap();
        assert!(system.contains("other advice"));
        assert!(system.contains("same advice"));
    }

    #[test]
    fn unknown_role_errors() {
        let (_dir, store, db) = fixture();
        let cb = ContextBuilder::default();
        assert!(cb
            .build(&store, &db, &ContextConfig::default(), "ghost", 1, 10)
            .is_err());
    }
}
