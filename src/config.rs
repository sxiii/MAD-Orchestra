//! Project configuration (`project.toml`) and agent registry loading.

use std::{collections::BTreeMap, path::PathBuf};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

/// Engine connection + generation settings.
#[derive(Debug, Clone, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModelConfig {
    /// OpenAI-compatible base URL of the MAD-Engine endpoint, e.g.
    /// `http://127.0.0.1:8080/v1`.
    pub base_url: String,
    /// Model id as served by the engine.
    pub model: String,
    /// Optional API key; local engines typically ignore it. Never
    /// serialized (`run --print-config` redacts secrets).
    #[serde(default, skip_serializing)]
    pub api_key: Option<String>,
    #[serde(default = "default_temperature")]
    pub temperature: f64,
    #[serde(default = "default_max_tokens")]
    pub max_tokens: u64,
    /// Use SSE streaming for completions (engine must support `stream`).
    #[serde(default)]
    pub streaming: bool,
    /// Per-stage engine-call budget in seconds (`[model] timeout_secs`): a
    /// stage whose engine call exceeds it is recorded as a failed run
    /// (error kind `timeout`) instead of hanging the chain. The CLI
    /// `run --stage-timeout` overrides it for one invocation; `None` leaves
    /// engine calls unbounded (the pipeline-level default).
    #[serde(default)]
    pub timeout_secs: Option<u64>,
}

fn default_temperature() -> f64 {
    0.7
}
fn default_max_tokens() -> u64 {
    2048
}

/// Environment variable overriding `[model] base_url`.
pub const ENV_BASE_URL: &str = "MAD_BASE_URL";
/// Environment variable overriding `[model] api_key` (keeps secrets out of
/// `project.toml`).
pub const ENV_API_KEY: &str = "MAD_API_KEY";

/// Which environment overrides are in effect.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EnvOverrides {
    pub base_url: bool,
    pub api_key: bool,
    /// Names of `[nodes]` entries whose `base_url` came from the environment
    /// (`MAD_NODE_<NAME>_URL`).
    pub nodes: Vec<String>,
}

impl EnvOverrides {
    /// True when at least one override is in effect.
    pub fn any(&self) -> bool {
        self.base_url || self.api_key || !self.nodes.is_empty()
    }

    /// Human-readable lines explaining the effective value sources, for
    /// `doctor`/`validate` output.
    pub fn describe(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.base_url {
            out.push(format!("model.base_url overridden by ${ENV_BASE_URL}"));
        }
        if self.api_key {
            out.push(format!("model.api_key taken from ${ENV_API_KEY}"));
        }
        for name in &self.nodes {
            out.push(format!(
                "nodes.{name}.base_url overridden by ${}",
                env_node_url_var(name)
            ));
        }
        out
    }
}

/// Environment variable name overriding `[nodes.<NAME>] base_url` (name
/// uppercased, `-`/`.` mapped to `_`), so remote hosts stay out of
/// `project.toml` like the `[model]` overrides.
pub fn env_node_url_var(name: &str) -> String {
    format!(
        "MAD_NODE_{}_URL",
        name.to_uppercase().replace(['-', '.'], "_")
    )
}

/// Treat an all-whitespace env value as unset (shell `export FOO=` noise).
fn non_empty(value: Option<String>) -> Option<String> {
    value.filter(|v| !v.trim().is_empty())
}

/// One remote engine node (future multi-machine support): stages reference
/// it as `role@node`.
#[derive(Debug, Clone, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NodeConfig {
    /// Endpoint URL; may be omitted when `${MAD_NODE_<NAME>_URL}` provides it
    /// (validation rejects a node with neither).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// Never serialized (`run --print-config` redacts secrets).
    #[serde(default, skip_serializing)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub streaming: bool,
}

/// A pipeline stage: a single role, or a group of roles run concurrently
/// (their contexts are snapshotted before the group starts).
#[derive(Debug, Clone, PartialEq)]
pub enum Stage {
    One(String),
    Group(Vec<String>),
}

impl Stage {
    /// All roles in this stage, in order.
    pub fn roles(&self) -> Vec<String> {
        match self {
            Stage::One(r) => vec![r.clone()],
            Stage::Group(rs) => rs.clone(),
        }
    }
}

/// Serde helper: a stage is either a string or an array of strings.
#[derive(Debug, Clone, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(untagged)]
pub enum StageRepr {
    One(String),
    Group(Vec<String>),
}

impl From<StageRepr> for Stage {
    fn from(r: StageRepr) -> Self {
        match r {
            StageRepr::One(s) => Stage::One(s),
            StageRepr::Group(mut v) => {
                if v.len() == 1 {
                    Stage::One(v.pop().unwrap())
                } else {
                    Stage::Group(v)
                }
            }
        }
    }
}

/// The chain and how many times it loops.
#[derive(Debug, Clone, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ChainConfig {
    /// Ordered stages, e.g. `["manager", ["scorer", "critic"], "verifyer"]`.
    pub stages: Vec<StageRepr>,
    /// Number of full chain iterations to run.
    #[serde(default = "default_iterations")]
    pub iterations: u32,
}

fn default_iterations() -> u32 {
    1
}

impl ChainConfig {
    pub fn stages(&self) -> Vec<Stage> {
        self.stages.iter().cloned().map(Stage::from).collect()
    }
}

/// Per-agent selection: variant plus optional generation overrides.
#[derive(Debug, Clone, Default, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentSelection {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u64>,
    /// Remote node for this role (`role@node`); defaults to the local engine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
}

/// Prompt-budget controls (architecture: context-budget management).
#[derive(Debug, Clone, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ContextConfig {
    /// Truncate each note body to this many chars.
    #[serde(default = "default_note_max_chars")]
    pub note_max_chars: usize,
    /// Truncate each state summary to this many chars.
    #[serde(default = "default_state_max_chars")]
    pub state_max_chars: usize,
    /// Max state entries injected (oldest dropped first).
    #[serde(default = "default_state_max_entries")]
    pub state_max_entries: usize,
    /// Note relevance TTL: notes older than this many iterations are
    /// excluded from prompts (`None` = keep all).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note_ttl_iterations: Option<u32>,
}

fn default_note_max_chars() -> usize {
    500
}
fn default_state_max_chars() -> usize {
    300
}
fn default_state_max_entries() -> usize {
    20
}

impl Default for ContextConfig {
    fn default() -> Self {
        Self {
            note_max_chars: default_note_max_chars(),
            state_max_chars: default_state_max_chars(),
            state_max_entries: default_state_max_entries(),
            note_ttl_iterations: None,
        }
    }
}

/// Retry policy for transient engine failures.
#[derive(Debug, Clone, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RetryConfig {
    /// Total attempts per stage (1 = no retry).
    #[serde(default = "default_attempts")]
    pub attempts: u32,
    /// Base delay between attempts; doubles each retry.
    #[serde(default = "default_delay_ms")]
    pub delay_ms: u64,
}

fn default_attempts() -> u32 {
    2
}
fn default_delay_ms() -> u64 {
    250
}

impl Default for RetryConfig {
    fn default() -> Self {
        Self {
            attempts: default_attempts(),
            delay_ms: default_delay_ms(),
        }
    }
}

/// Per-iteration artifact snapshots.
#[derive(Debug, Clone, Default, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SnapshotConfig {
    /// `git commit` PLAN.md/STATE.md after each iteration (only when the
    /// workspace is a git repo; opt-in).
    #[serde(default)]
    pub git: bool,
}

/// Post-run maintenance options.
#[derive(Debug, Clone, Default, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MaintenanceConfig {
    /// After `run`, VACUUM the db automatically when the file grew past this
    /// many MiB (`None` = off).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_vacuum_mb: Option<u64>,
}

/// A fully parsed `project.toml`.
#[derive(Debug, Clone, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectConfig {
    pub model: ModelConfig,
    pub chain: ChainConfig,
    /// role -> selection (variant, overrides, node).
    #[serde(default)]
    pub agents: BTreeMap<String, AgentSelection>,
    /// Remote engine nodes: name -> endpoint.
    #[serde(default)]
    pub nodes: BTreeMap<String, NodeConfig>,
    #[serde(default)]
    pub context: ContextConfig,
    #[serde(default)]
    pub retry: RetryConfig,
    #[serde(default)]
    pub maintenance: MaintenanceConfig,
    #[serde(default)]
    pub snapshot: SnapshotConfig,
    /// Directory holding `agents/` and workspace files; defaults to the
    /// directory containing this file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<PathBuf>,
}

/// Resolve a `--project` argument that may point either at a `project.toml`
/// file or at a workspace directory: a directory resolves to the
/// `project.toml` inside it. Convenience for monorepo-style layouts where
/// passing the project root reads better than the file path.
pub fn resolve_project_path(path: &std::path::Path) -> PathBuf {
    if path.is_dir() {
        path.join("project.toml")
    } else {
        path.to_path_buf()
    }
}

/// Parse `project.toml` text, surfacing the toml span as a line/column hint
/// in the error (raw parser messages alone are hard to locate in big files).
fn parse_with_span(path: &std::path::Path, text: &str) -> Result<ProjectConfig> {
    match toml::from_str(text) {
        Ok(cfg) => Ok(cfg),
        Err(e) => {
            let hint = e.span().map(|range| {
                let line = text[..range.start].matches('\n').count() + 1;
                let line_start = text[..range.start].rfind('\n').map(|i| i + 1).unwrap_or(0);
                let col = range.start - line_start + 1;
                format!(" (line {line}, col {col})")
            });
            let hint = hint.unwrap_or_default();
            Err(anyhow::Error::new(e).context(format!("parsing {}{hint}", path.display())))
        }
    }
}

impl ProjectConfig {
    pub fn load(path: &std::path::Path) -> Result<Self> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let mut cfg: Self = parse_with_span(path, &text)?;
        cfg.apply_env_overrides();
        cfg.validate()?;
        Ok(cfg)
    }

    /// Parse and validate TOML text **without** env overrides — used by the
    /// API config editor, where the submitted text must round-trip verbatim.
    /// Parse errors carry line/column hints via [`parse_with_span`].
    pub fn parse_validated(text: &str) -> Result<Self> {
        let cfg: Self = parse_with_span(std::path::Path::new("<input>"), text)?;
        cfg.validate()?;
        Ok(cfg)
    }

    /// Apply [`ENV_BASE_URL`] / [`ENV_API_KEY`] overrides from the process
    /// environment. Empty values are ignored; CLI `--base-url` still wins
    /// (callers apply it after loading).
    pub fn apply_env_overrides(&mut self) -> EnvOverrides {
        self.apply_env_overrides_with(|key| std::env::var(key).ok())
    }

    /// Same as [`apply_env_overrides`](Self::apply_env_overrides) with an
    /// injectable env lookup (for tests).
    pub fn apply_env_overrides_with(
        &mut self,
        lookup: impl Fn(&str) -> Option<String>,
    ) -> EnvOverrides {
        let mut applied = EnvOverrides::default();
        if let Some(url) = non_empty(lookup(ENV_BASE_URL)) {
            self.model.base_url = url;
            applied.base_url = true;
        }
        if let Some(key) = non_empty(lookup(ENV_API_KEY)) {
            self.model.api_key = Some(key);
            applied.api_key = true;
        }
        for (name, node) in &mut self.nodes {
            if let Some(url) = non_empty(lookup(&env_node_url_var(name))) {
                node.base_url = Some(url);
                applied.nodes.push(name.clone());
            }
        }
        applied
    }

    /// Overrides currently in effect, derived from the process environment —
    /// lets `doctor`/`validate` say where `[model]`/`[nodes]` values really
    /// came from.
    pub fn active_env_overrides(&self) -> EnvOverrides {
        let mut nodes = Vec::new();
        for name in self.nodes.keys() {
            if non_empty(std::env::var(env_node_url_var(name)).ok()).is_some() {
                nodes.push(name.clone());
            }
        }
        EnvOverrides {
            base_url: non_empty(std::env::var(ENV_BASE_URL).ok()).is_some(),
            api_key: non_empty(std::env::var(ENV_API_KEY).ok()).is_some(),
            nodes,
        }
    }

    pub fn validate(&self) -> Result<()> {
        // Empty `chain.stages` parses but is a silent no-op: `doctor`/
        // `validate` surface it as a lint warning (see `lint_checks`), not a
        // hard error.
        if self.chain.iterations == 0 {
            bail!("chain.iterations must be >= 1");
        }
        for stage in self.chain.stages() {
            let roles = stage.roles();
            for (i, role) in roles.iter().enumerate() {
                if roles[..i].contains(role) {
                    let stage_desc = roles.join(", ");
                    bail!("stage [{stage_desc}] lists duplicate role `{role}`");
                }
            }
        }
        for (role, sel) in &self.agents {
            if let Some(v) = &sel.variant {
                if v.is_empty() {
                    bail!("agent `{role}`: variant must not be empty");
                }
            }
            if let Some(node) = &sel.node {
                if !self.nodes.contains_key(node) {
                    bail!("agent `{role}`: unknown node `{node}`");
                }
            }
        }
        for (name, node) in &self.nodes {
            if node.base_url.as_deref().is_none_or(str::is_empty) {
                bail!(
                    "node `{name}`: base_url missing (set it in project.toml \
                     or via ${})",
                    env_node_url_var(name)
                );
            }
        }
        Ok(())
    }

    /// Roles configured under `[agents]` that no chain stage uses
    /// (dead config, worth warning about).
    pub fn unused_agents(&self) -> Vec<String> {
        let used: std::collections::HashSet<String> =
            self.chain.stages().iter().flat_map(|s| s.roles()).collect();
        self.agents
            .keys()
            .filter(|role| !used.contains(*role))
            .cloned()
            .collect()
    }

    /// Returns `Some(count)` if `chain.iterations` exceeds a reasonable
    /// threshold (100), catching typos that waste engine time.
    pub fn warn_large_iterations(&self) -> Option<u32> {
        const THRESHOLD: u32 = 100;
        if self.chain.iterations > THRESHOLD {
            Some(self.chain.iterations)
        } else {
            None
        }
    }

    /// Names under `[nodes]` that no agent selects (dead config, worth
    /// warning about — like [`unused_agents`](Self::unused_agents)).
    pub fn unused_nodes(&self) -> Vec<String> {
        let used: std::collections::HashSet<String> = self
            .agents
            .values()
            .filter_map(|sel| sel.node.clone())
            .collect();
        self.nodes
            .keys()
            .filter(|name| !used.contains(*name))
            .cloned()
            .collect()
    }

    /// Variant selected for `role` (None if the agent has no selection).
    pub fn variant_of(&self, role: &str) -> Option<&str> {
        self.agents.get(role)?.variant.as_deref()
    }

    pub fn selection_of(&self, role: &str) -> Option<&AgentSelection> {
        self.agents.get(role)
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
    /// Chain roles without a directory are *not* an error here — use
    /// [`unknown_stage_roles`](Self::unknown_stage_roles) to warn about them.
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
        Ok(store)
    }

    /// Chain stage roles with no agent dir on disk (warned about, not fatal:
    /// the stages are skipped at runtime).
    pub fn unknown_stage_roles(&self, cfg: &ProjectConfig) -> Vec<String> {
        let mut missing = Vec::new();
        for stage in cfg.chain.stages() {
            for role in stage.roles() {
                if !self.agents.contains_key(&role) && !missing.contains(&role) {
                    missing.push(role);
                }
            }
        }
        missing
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

    const MINIMAL: &str = r#"
[model]
base_url = "http://127.0.0.1:8080/v1"
model = "qwen4-35b-a3b"
[chain]
stages = ["manager", "developer"]
"#;

    #[test]
    fn resolve_project_path_accepts_file_or_directory() {
        let dir = std::env::temp_dir().join("mad_resolve_project_test");
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = dir.join("project.toml");
        std::fs::write(&cfg, "").unwrap();

        // A file path is used as-is.
        assert_eq!(resolve_project_path(&cfg), cfg);
        // A directory resolves to its project.toml.
        assert_eq!(resolve_project_path(&dir), cfg);
        // A non-existent path stays as-is (errors surface at load time).
        let missing = dir.join("nope");
        assert_eq!(resolve_project_path(&missing), missing);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn parses_minimal_config() {
        let cfg: ProjectConfig = toml::from_str(MINIMAL).unwrap();
        assert_eq!(cfg.chain.iterations, 1);
        assert_eq!(cfg.model.temperature, 0.7);
        assert!(!cfg.model.streaming);
        assert!(cfg.agents.is_empty());
        assert_eq!(cfg.retry.attempts, 2);
        assert_eq!(cfg.context.note_max_chars, 500);
        assert_eq!(cfg.context.note_ttl_iterations, None);
    }

    #[test]
    fn parses_note_ttl() {
        let cfg: ProjectConfig = toml::from_str(
            r#"
[model]
base_url = "u"
model = "m"
[chain]
stages = ["manager"]
[context]
note_ttl_iterations = 4
"#,
        )
        .unwrap();
        assert_eq!(cfg.context.note_ttl_iterations, Some(4));
    }

    #[test]
    fn parses_stage_groups_and_nodes() {
        let cfg: ProjectConfig = toml::from_str(
            r#"
[model]
base_url = "u"
model = "m"
[chain]
stages = ["manager", ["scorer", "critic"], "verifyer"]
[nodes.box2]
base_url = "http://10.0.0.2:8080/v1"
[agents.critic]
node = "box2"
temperature = 0.2
"#,
        )
        .unwrap();
        let stages = cfg.chain.stages();
        assert_eq!(stages[0], Stage::One("manager".into()));
        assert_eq!(
            stages[1],
            Stage::Group(vec!["scorer".into(), "critic".into()])
        );
        assert_eq!(cfg.selection_of("critic").unwrap().temperature, Some(0.2));
        cfg.validate().unwrap();
    }

    #[test]
    fn single_element_array_collapses_to_one() {
        let cfg: ProjectConfig = toml::from_str(
            r#"
[model]
base_url = "u"
model = "m"
[chain]
stages = [["manager"]]
"#,
        )
        .unwrap();
        assert_eq!(cfg.chain.stages()[0], Stage::One("manager".into()));
    }

    #[test]
    fn rejects_unknown_node() {
        let cfg: ProjectConfig = toml::from_str(
            r#"
[model]
base_url = "u"
model = "m"
[chain]
stages = ["manager"]
[agents.manager]
node = "ghost"
"#,
        )
        .unwrap();
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn empty_chain_parses_and_validates() {
        // Empty stages is a silent no-op the linter warns about, not a hard
        // config error.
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
        assert!(cfg.validate().is_ok());
        assert!(cfg.chain.stages().is_empty());
    }

    #[test]
    fn rejects_duplicate_roles_in_stage_group() {
        let cfg: ProjectConfig = toml::from_str(
            r#"
[model]
base_url = "u"
model = "m"
[chain]
stages = ["manager", ["scorer", "critic", "scorer"]]
"#,
        )
        .unwrap();
        let err = cfg.validate().unwrap_err().to_string();
        assert!(err.contains("duplicate role"), "unexpected: {err}");
    }

    #[test]
    fn allows_same_role_in_different_stages() {
        let cfg: ProjectConfig = toml::from_str(
            r#"
[model]
base_url = "u"
model = "m"
[chain]
stages = ["manager", "developer", "manager"]
"#,
        )
        .unwrap();
        cfg.validate().unwrap();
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
    fn flags_unused_agents() {
        let cfg: ProjectConfig = toml::from_str(
            r#"
[model]
base_url = "u"
model = "m"
[chain]
stages = ["manager", ["scorer", "critic"]]
[agents.manager]
variant = "task-driven"
[agents.developer]
temperature = 0.5
[agents.zombie]
node = "box2"
[nodes.box2]
base_url = "http://10.0.0.2:8080/v1"
"#,
        )
        .unwrap();
        assert_eq!(
            cfg.unused_agents(),
            vec!["developer".to_string(), "zombie".to_string()]
        );
    }

    #[test]
    fn no_unused_agents_when_all_used() {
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
        assert!(cfg.unused_agents().is_empty());
    }

    #[test]
    fn flags_unused_nodes() {
        let cfg: ProjectConfig = toml::from_str(
            r#"
[model]
base_url = "u"
model = "m"
[chain]
stages = ["manager"]
[agents.manager]
node = "box2"
[nodes.box2]
base_url = "http://10.0.0.2:8080/v1"
[nodes.box3]
base_url = "http://10.0.0.3:8080/v1"
"#,
        )
        .unwrap();
        assert_eq!(cfg.unused_nodes(), vec!["box3".to_string()]);
    }

    #[test]
    fn no_unused_nodes_when_all_referenced() {
        let cfg: ProjectConfig = toml::from_str(
            r#"
[model]
base_url = "u"
model = "m"
[chain]
stages = ["manager"]
[agents.manager]
node = "box2"
[nodes.box2]
base_url = "http://10.0.0.2:8080/v1"
"#,
        )
        .unwrap();
        assert!(cfg.unused_nodes().is_empty());
    }

    #[test]
    fn warn_large_iterations_triggers_above_threshold() {
        let cfg: ProjectConfig = toml::from_str(
            r#"
[model]
base_url = "u"
model = "m"
[chain]
stages = ["manager"]
iterations = 101
"#,
        )
        .unwrap();
        assert_eq!(cfg.warn_large_iterations(), Some(101));
    }

    #[test]
    fn warn_large_iterations_silent_at_threshold() {
        let cfg: ProjectConfig = toml::from_str(
            r#"
[model]
base_url = "u"
model = "m"
[chain]
stages = ["manager"]
iterations = 100
"#,
        )
        .unwrap();
        assert_eq!(cfg.warn_large_iterations(), None);
    }

    #[test]
    fn warn_large_iterations_silent_for_normal() {
        let cfg: ProjectConfig = toml::from_str(
            r#"
[model]
base_url = "u"
model = "m"
[chain]
stages = ["manager"]
iterations = 3
"#,
        )
        .unwrap();
        assert_eq!(cfg.warn_large_iterations(), None);
    }

    #[test]
    fn env_overrides_replace_base_url_and_api_key() {
        let mut cfg: ProjectConfig = toml::from_str(MINIMAL).unwrap();
        let env = [
            (ENV_BASE_URL, "http://10.1.2.3:9000/v1".to_string()),
            (ENV_API_KEY, "s3cret".to_string()),
        ];
        let applied = cfg.apply_env_overrides_with(|k| {
            env.iter()
                .find(|(name, _)| *name == k)
                .map(|(_, v)| v.clone())
        });
        assert_eq!(
            applied,
            EnvOverrides {
                base_url: true,
                api_key: true,
                nodes: vec![],
            }
        );
        assert_eq!(cfg.model.base_url, "http://10.1.2.3:9000/v1");
        assert_eq!(cfg.model.api_key.as_deref(), Some("s3cret"));
        assert_eq!(
            applied.describe(),
            vec![
                "model.base_url overridden by $MAD_BASE_URL".to_string(),
                "model.api_key taken from $MAD_API_KEY".to_string()
            ]
        );
    }

    #[test]
    fn empty_env_values_are_ignored() {
        let mut cfg: ProjectConfig = toml::from_str(MINIMAL).unwrap();
        let applied = cfg.apply_env_overrides_with(|k| {
            if k == ENV_BASE_URL {
                Some("   ".to_string())
            } else {
                None
            }
        });
        assert!(!applied.any());
        assert_eq!(cfg.model.base_url, "http://127.0.0.1:8080/v1");
        assert_eq!(cfg.model.api_key, None);
    }

    #[test]
    fn no_env_overrides_is_a_noop() {
        let mut cfg: ProjectConfig = toml::from_str(MINIMAL).unwrap();
        let applied = cfg.apply_env_overrides_with(|_| None);
        assert!(!applied.any());
        assert!(applied.describe().is_empty());
        assert_eq!(cfg.model.base_url, "http://127.0.0.1:8080/v1");
    }

    #[test]
    fn node_env_overrides_replace_base_url() {
        let mut cfg: ProjectConfig = toml::from_str(
            r#"
[model]
base_url = "u"
model = "m"
[chain]
stages = ["manager"]
[agents.manager]
node = "box-2"
[nodes.box-2]
"#,
        )
        .unwrap();
        // Without the env var, a node has no base_url — invalid.
        assert!(cfg.validate().is_err());
        let applied = cfg.apply_env_overrides_with(|k| {
            (k == "MAD_NODE_BOX_2_URL").then(|| "http://10.0.0.2:8080/v1".to_string())
        });
        assert_eq!(applied.nodes, vec!["box-2".to_string()]);
        assert_eq!(
            cfg.nodes["box-2"].base_url.as_deref(),
            Some("http://10.0.0.2:8080/v1")
        );
        cfg.validate().unwrap();
        assert!(applied.describe()[0].contains("nodes.box-2"));
    }

    #[test]
    fn node_without_base_url_is_invalid() {
        let cfg: ProjectConfig = toml::from_str(
            r#"
[model]
base_url = "u"
model = "m"
[chain]
stages = ["manager"]
[nodes.box2]
"#,
        )
        .unwrap();
        let err = cfg.validate().unwrap_err().to_string();
        assert!(err.contains("MAD_NODE_BOX2_URL"), "unexpected: {err}");
    }

    #[test]
    fn parse_error_carries_line_hint() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("project.toml");
        std::fs::write(&path, "[model]\nmodel = \"m\"\nchain = 5\n").unwrap();
        let err = ProjectConfig::load(&path).unwrap_err().to_string();
        assert!(err.contains("line 3"), "unexpected: {err}");
    }

    #[test]
    fn maintenance_section_defaults_off() {
        let cfg: ProjectConfig = toml::from_str(MINIMAL).unwrap();
        assert_eq!(cfg.maintenance.auto_vacuum_mb, None);
        assert!(!cfg.snapshot.git);
    }

    #[test]
    fn snapshot_and_maintenance_sections_parse() {
        let cfg: ProjectConfig = toml::from_str(
            r#"
[model]
base_url = "u"
model = "m"
[chain]
stages = ["manager"]
[snapshot]
git = true
[maintenance]
auto_vacuum_mb = 256
"#,
        )
        .unwrap();
        assert!(cfg.snapshot.git);
        assert_eq!(cfg.maintenance.auto_vacuum_mb, Some(256));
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
        assert!(store.unknown_stage_roles(&cfg).is_empty());
        assert_eq!(a.description, "Manager role");
        assert_eq!(a.variant_text.as_deref(), Some("Be terse."));
        assert_eq!(store.roster()[0].0, "manager");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn unknown_chain_role_loads_and_is_reported() {
        let dir = std::env::temp_dir().join(format!(
            "mad-agents-unknown-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(dir.join("manager")).unwrap();
        std::fs::write(dir.join("manager/AGENT.md"), "Manager role").unwrap();
        std::fs::create_dir_all(dir.join("scorer")).unwrap();
        std::fs::write(dir.join("scorer/AGENT.md"), "Scores work").unwrap();
        let cfg: ProjectConfig = toml::from_str(
            r#"
[model]
base_url = "u"
model = "m"
[chain]
stages = ["manager", "ghost", ["scorer", "ghost"]]
"#,
        )
        .unwrap();
        // Missing role dirs are no longer fatal at load time.
        let store = AgentStore::load(&dir, &cfg).unwrap();
        assert_eq!(store.unknown_stage_roles(&cfg), vec!["ghost".to_string()]);
        std::fs::remove_dir_all(&dir).ok();
    }
}
