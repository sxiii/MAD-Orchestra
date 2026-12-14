//! Resolved-run-plan rendering shared by the CLI (`run --dry-run --json`)
//! and the control API (`POST /api/run` with `"dry_run": true`): the chain,
//! agents, variants, nodes, and warnings a run would execute — without
//! touching the engine or the database.

use std::path::Path;

use anyhow::Result;

/// The resolved plan as JSON: model settings, env overrides, iteration
/// count, stage list (with per-role variant/node/temperature overrides),
/// node registry, context limits, retry policy, agents found on disk, and
/// dead-config warnings. `workspace` is the resolved project workspace (the
/// `agents/` directory is read from it).
pub fn plan_json(
    workspace: &Path,
    cfg: &crate::config::ProjectConfig,
) -> Result<serde_json::Value> {
    use crate::config::{AgentStore, Stage};

    let role_json = |role: &str| {
        let sel = cfg.selection_of(role);
        serde_json::json!({
            "role": role,
            "variant": sel.and_then(|s| s.variant.clone()),
            "node": sel.and_then(|s| s.node.clone()),
            "temperature": sel.and_then(|s| s.temperature),
            "max_tokens": sel.and_then(|s| s.max_tokens),
        })
    };
    let stages: Vec<serde_json::Value> = cfg
        .chain
        .stages()
        .iter()
        .enumerate()
        .map(|(i, stage)| match stage {
            Stage::One(role) => serde_json::json!({
                "stage": i + 1,
                "parallel": false,
                "roles": [role_json(role)],
            }),
            Stage::Group(roles) => serde_json::json!({
                "stage": i + 1,
                "parallel": true,
                "roles": roles.iter().map(|r| role_json(r)).collect::<Vec<_>>(),
            }),
        })
        .collect();
    let mut nodes = serde_json::Map::new();
    for (name, node) in &cfg.nodes {
        nodes.insert(
            name.clone(),
            serde_json::json!({
                "url": node.base_url.clone().unwrap_or_else(|| {
                    format!("(from ${})", crate::config::env_node_url_var(name))
                }),
                "streaming": node.streaming,
            }),
        );
    }
    let mut agents_on_disk: Vec<serde_json::Value> = Vec::new();
    let agents_dir = workspace.join("agents");
    if agents_dir.is_dir() {
        let store = AgentStore::load(&agents_dir, cfg)?;
        for (name, desc) in store.roster() {
            let variant = cfg.selection_of(&name).and_then(|s| s.variant.clone());
            agents_on_disk.push(serde_json::json!({
                "role": name, "variant": variant, "description": desc,
            }));
        }
    }
    let mut warnings: Vec<String> = Vec::new();
    for role in cfg.unused_agents() {
        warnings.push(format!("[agents] `{role}` is not used by any chain stage"));
    }
    for node in cfg.unused_nodes() {
        warnings.push(format!("[nodes] `{node}` is not selected by any agent"));
    }
    if let Some(n) = cfg.warn_large_iterations() {
        warnings.push(format!("chain.iterations = {n} (unusually large)"));
    }
    Ok(serde_json::json!({
        "model": {
            "base_url": cfg.model.base_url,
            "model": cfg.model.model,
            "temperature": cfg.model.temperature,
            "max_tokens": cfg.model.max_tokens,
            "streaming": cfg.model.streaming,
            "api_key_set": cfg.model.api_key.is_some(),
            "timeout_secs": cfg.model.timeout_secs,
        },
        "env_overrides": cfg.active_env_overrides().describe(),
        "iterations": cfg.chain.iterations,
        "stages": stages,
        "nodes": nodes,
        "context": {
            "note_max_chars": cfg.context.note_max_chars,
            "state_max_chars": cfg.context.state_max_chars,
            "state_max_entries": cfg.context.state_max_entries,
            "note_ttl_iterations": cfg.context.note_ttl_iterations,
        },
        "retry": {
            "attempts": cfg.retry.attempts,
            "delay_ms": cfg.retry.delay_ms,
        },
        "agents_on_disk": agents_on_disk,
        "warnings": warnings,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_json_covers_model_chain_and_warnings() {
        let dir = tempfile::tempdir().unwrap();
        let cfg: crate::config::ProjectConfig = toml::from_str(
            r#"
[model]
base_url = "http://127.0.0.1:8080/v1"
model = "test"
timeout_secs = 30

[chain]
stages = ["manager", ["developer", "tester"]]
iterations = 3

[agents.ghost]
variant = "default"
"#,
        )
        .unwrap();
        let value = plan_json(dir.path(), &cfg).unwrap();
        assert_eq!(value["model"]["timeout_secs"], 30);
        assert_eq!(value["iterations"], 3);
        assert_eq!(value["stages"][0]["parallel"], false);
        assert_eq!(value["stages"][1]["parallel"], true);
        assert_eq!(value["stages"][1]["roles"].as_array().unwrap().len(), 2);
        // `manager` is on the chain; no agents dir exists, so nothing on disk.
        assert!(value["agents_on_disk"].as_array().unwrap().is_empty());
        // `ghost` is configured but not on any stage: a dead-config warning.
        let warnings = value["warnings"].as_array().unwrap();
        assert!(
            warnings
                .iter()
                .any(|w| w.as_str().unwrap().contains("ghost")),
            "{warnings:?}"
        );
    }
}
