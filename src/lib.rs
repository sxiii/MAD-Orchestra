//! MAD-Orchestra: a sequential multi-agent orchestrator over a single local
//! LLM engine (MAD-Engine, OpenAI-compatible endpoint).
//!
//! Design follows `ARCHITECTURE.md`: a deterministic chain scheduler runs
//! agents one-by-one with a fresh context per run; SQLite (WAL) is the source
//! of truth; Markdown/Git holds human-readable plans and state.

pub mod api;
pub mod config;
pub mod context;
pub mod db;
pub mod doctor;
pub mod engine;
pub mod pipeline;
pub mod plan;
pub mod runner;
pub mod status;
pub mod timestamp;
pub mod types;

pub use config::ProjectConfig;
pub use db::Db;
pub use pipeline::Pipeline;
pub use types::AgentResult;
