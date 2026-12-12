//! Project configuration (`project.toml`) and agent registry loading.

use std::{collections::BTreeMap, path::PathBuf};

use anyhow::{bail, Context, Result};
use serde::Deserialize;

/// Engine connection + generation settings.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelConfig {
    /// OpenAI-compatible base URL of the MAD-Engine endpoint, e.g.
    /// `http://127.0.0.1:8080/v1`.
    pub base_url: String,
    /// Model id as served by the engine.
    pub model: String,
    /// Optional API key; local engines typically ignore it.
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default = "default_temperature")]
    pub temperature: f64,
    #[serde(default = "default_max_tokens")]
    pub max_tokens: u64,
}

fn default_temperature() -> f64 {
    0.7
}
fn default_max_tokens() -> u64 {
    2048
}

/// The sequential chain and how many times it loops.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChainConfig {
    /// Ordered roles, e.g. `["manager", "developer", "tester", ...]`.
    pub stages: Vec<String>,
    /// Number of full chain iterations to run.
    #[serde(default = "default_iterations")]
    pub iterations: u32,
}

fn default_iterations() -> u32 {
    1
}

/// Per-agent selection: which variant to run.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentSelection {
    pub variant: String,
}

/// A fully parsed `project.toml`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectConfig {
    pub model: ModelConfig,
    pub chain: ChainConfig,
    /// role -> selection (variant). Roles not listed fall back to their
    /// default variant (first variant alphabetically, or `default.md`).
    #[serde(default)]
    pub agents: BTreeMap<String, AgentSelection>,
    /// Directory holding `agents/` and workspace files; defaults to the
    /// directory containing this file.
    #[serde(default)]
    pub root: Option<PathBuf>,
}

impl ProjectConfig {
    pub fn load(path: &std::path::Path) -> Result<Self> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let cfg: Self =
            toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn validate(&self) -> Result<()> {
        if self.chain.stages.is_empty() {
            bail!("chain.stages is empty");
        }
        if self.chain.iterations == 0 {
            bail!("chain.iterations must be >= 1");
        }
        for (role, sel) in &self.agents {
            if sel.variant.is_empty() {
                bail!("agent `{role}`: variant must not be empty");
            }
        }
        Ok(())
    }

    /// Variant selected for `role` (empty if the agent has no selection).
    pub fn variant_of(&self, role: &str) -> Option<&str> {
        self.agents.get(role).map(|s| s.variant.as_str())
    }
}

/// One agent role loaded from disk.
#[derive(Debug, Clone)]
pub struct Agent {
    pub name: String,
    /// Contents of `AGENT.md`.
    pub description: String,
    /// Selected variant name (may be `None` when using the base description).
    pub variant: Option<String>,
    /// Contents of the selected variant file, if any.
    pub variant_text: Option<String>,
}

/// Loads agents from `<root>/agents/<role>/` (`AGENT.md` + `variants/*.md`).
#[derive(Debug, Default)]
pub struct AgentStore {
    agents: BTreeMap<String, Agent>,
}

impl AgentStore {
    /// Load all roles present in `agents_dir`, selecting variants per config.
    /// Every stage in the chain must exist on disk.
    pub fn load(agents_dir: &std::path::Path, cfg: &ProjectConfig) -> Result<Self> {
        let mut store = Self::default();
        let mut roles: Vec<String> = std::fs::read_dir(agents_dir)
            .with_context(|| format!("reading agents dir {}", agents_dir.display()))?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.is_dir())
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        roles.sort_unstable();
        for role in &roles {
            store.load_role(agents_dir, role, cfg.variant_of(role))?;
        }
        for stage in &cfg.chain.stages {
            if !store.agents.contains_key(stage) {
                bail!(
                    "chain stage `{stage}` has no agent dir at {}",
                    agents_dir.join(stage).display()
                );
            }
        }
        Ok(store)
    }

    fn load_role(
        &mut self,
        agents_dir: &std::path::Path,
        role: &str,
        variant: Option<&str>,
    ) -> Result<()> {
        let dir = agents_dir.join(role);
        let description = std::fs::read_to_string(dir.join("AGENT.md"))
            .with_context(|| format!("reading {}", dir.join("AGENT.md").display()))?;
        let (variant, variant_text) = match variant {
            None => (None, None),
            Some(v) => {
                let text = std::fs::read_to_string(dir.join("variants").join(format!("{v}.md")))
                    .with_context(|| {
                        format!(
                            "missing variant `{v}` for `{role}` at {}",
                            dir.join("variants").display()
                        )
                    })?;
                (Some(v.to_string()), Some(text))
            }
        };
        self.agents.insert(
            role.to_string(),
            Agent {
                name: role.to_string(),
                description,
                variant,
                variant_text,
            },
        );
        Ok(())
    }

    pub fn get(&self, role: &str) -> Option<&Agent> {
        self.agents.get(role)
    }

    /// Roster lines for prompts: every agent and its first description line.
    pub fn roster(&self) -> Vec<(String, String)> {
        self.agents
            .values()
            .map(|a| {
                let first = a
                    .description
                    .lines()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or("");
                (a.name.clone(), first.trim().to_string())
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_minimal_config() {
        let cfg: ProjectConfig = toml::from_str(
            r#"
[model]
base_url = "http://127.0.0.1:8080/v1"
model = "qwen4-35b-a3b"
[chain]
stages = ["manager", "developer"]
"#,
        )
        .unwrap();
        assert_eq!(cfg.chain.iterations, 1);
        assert_eq!(cfg.model.temperature, 0.7);
        assert!(cfg.agents.is_empty());
    }

    #[test]
    fn rejects_empty_chain() {
        let cfg: ProjectConfig = toml::from_str(
            r#"
[model]
base_url = "u"
model = "m"
[chain]
stages = []
"#,
        )
        .unwrap();
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn rejects_unknown_fields() {
        assert!(toml::from_str::<ProjectConfig>(
            r#"
[model]
base_url = "u"
model = "m"
bad = 1
[chain]
stages = ["a"]
"#
        )
        .is_err());
    }

    #[test]
    fn loads_agents_from_disk() {
        let dir = std::env::temp_dir().join(format!("mad-agents-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("manager/variants")).unwrap();
        std::fs::write(dir.join("manager/AGENT.md"), "Manager role").unwrap();
        std::fs::write(dir.join("manager/variants/task-driven.md"), "Be terse.").unwrap();
        let cfg: ProjectConfig = toml::from_str(
            r#"
[model]
base_url = "u"
model = "m"
[chain]
stages = ["manager"]
[agents.manager]
variant = "task-driven"
"#,
        )
        .unwrap();
        let store = AgentStore::load(&dir, &cfg).unwrap();
        let a = store.get("manager").unwrap();
        assert_eq!(a.description, "Manager role");
        assert_eq!(a.variant_text.as_deref(), Some("Be terse."));
        assert_eq!(store.roster()[0].0, "manager");
        std::fs::remove_dir_all(&dir).ok();
    }
}
