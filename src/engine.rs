//! Engine abstraction: a trait with a real (rig-core over the OpenAI-compatible
//! MAD-Engine endpoint) implementation and a mock for tests.

use std::future::Future;
use std::pin::Pin;

use anyhow::{anyhow, Context, Result};
use rig_core::completion::CompletionRequest;
use rig_core::providers::openai::OpenAIConfig;
use rig_core::wire::Secret;

use crate::config::ModelConfig;
use crate::types::AgentResult;

/// One completion request: system prompt + user prompt.
#[derive(Debug, Clone)]
pub struct Completion<'a> {
    pub system: &'a str,
    pub user: &'a str,
}

/// A completed response: text plus optional token usage.
#[derive(Debug, Clone, Default)]
pub struct CompletionOut {
    pub text: String,
    pub prompt_tokens: Option<u32>,
    pub completion_tokens: Option<u32>,
}

/// The single thing the pipeline needs from an LLM engine.
pub trait Engine: Send + Sync {
    fn complete<'a>(
        &'a self,
        req: Completion<'a>,
    ) -> Pin<Box<dyn Future<Output = Result<CompletionOut>> + Send + 'a>>;
}

/// Real engine: rig-core's OpenAI chat-completions wire against MAD-Engine,
/// with JSON-schema structured output.
#[derive(Debug)]
pub struct RigEngine {
    model: rig_core::driver::Model<
        rig_core::providers::openai::wire::Chat,
        rig_core::http_client::DynHttpClient,
    >,
    temperature: f64,
    max_tokens: u64,
    schema: rig_core::schemars::Schema,
}

impl RigEngine {
    pub fn new(cfg: &ModelConfig) -> Result<Self> {
        let key = cfg.api_key.clone().unwrap_or_else(|| "local".into());
        let openai = OpenAIConfig::new(Secret::from(key.as_str()))
            .with_base_url(cfg.base_url.clone())
            .client();
        Ok(Self {
            model: openai.chat(cfg.model.clone()),
            temperature: cfg.temperature,
            max_tokens: cfg.max_tokens,
            schema: rig_core::schemars::schema_for!(AgentResult),
        })
    }
}

impl Engine for RigEngine {
    fn complete<'a>(
        &'a self,
        req: Completion<'a>,
    ) -> Pin<Box<dyn Future<Output = Result<CompletionOut>> + Send + 'a>> {
        Box::pin(async move {
            let request = CompletionRequest::new(req.user)
                .message(rig_core::completion::Message::system(req.system))
                .output_schema(Some(self.schema.clone()))
                .temperature(self.temperature)
                .max_tokens(self.max_tokens);
            let response = self
                .model
                .call(request)
                .await
                .context("MAD-Engine completion request")?;
            Ok(CompletionOut {
                text: response.text(),
                prompt_tokens: response
                    .usage
                    .input_tokens
                    .and_then(|v| u32::try_from(v).ok()),
                completion_tokens: response
                    .usage
                    .output_tokens
                    .and_then(|v| u32::try_from(v).ok()),
            })
        })
    }
}

/// Deterministic engine for tests: replays canned responses in order; when
/// exhausted, returns a generic valid `AgentResult`.
#[derive(Debug, Default)]
pub struct MockEngine {
    responses: std::sync::Mutex<std::collections::VecDeque<String>>,
    calls: std::sync::atomic::AtomicUsize,
}

impl MockEngine {
    pub fn with_responses(responses: Vec<String>) -> Self {
        Self {
            responses: std::sync::Mutex::new(responses.into()),
            calls: Default::default(),
        }
    }

    pub fn call_count(&self) -> usize {
        self.calls.load(std::sync::atomic::Ordering::Relaxed)
    }
}

impl Engine for MockEngine {
    fn complete<'a>(
        &'a self,
        _req: Completion<'a>,
    ) -> Pin<Box<dyn Future<Output = Result<CompletionOut>> + Send + 'a>> {
        let next = self
            .responses
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| r#"{"summary":"mock result"}"#.into());
        self.calls
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Box::pin(async move {
            Ok(CompletionOut {
                text: next,
                prompt_tokens: None,
                completion_tokens: None,
            })
        })
    }
}

/// Engine that always fails (error-path tests).
#[derive(Debug, Default)]
pub struct FailingEngine;

impl Engine for FailingEngine {
    fn complete<'a>(
        &'a self,
        _req: Completion<'a>,
    ) -> Pin<Box<dyn Future<Output = Result<CompletionOut>> + Send + 'a>> {
        Box::pin(async move { Err(anyhow!("engine unreachable")) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn mock_engine_replays_then_defaults() {
        let e = MockEngine::with_responses(vec!["{\"summary\":\"a\"}".into()]);
        let first = e
            .complete(Completion {
                system: "s",
                user: "u",
            })
            .await
            .unwrap();
        assert!(first.text.contains("\"a\""));
        let second = e
            .complete(Completion {
                system: "s",
                user: "u",
            })
            .await
            .unwrap();
        assert!(second.text.contains("mock result"));
        assert_eq!(e.call_count(), 2);
    }

    #[tokio::test]
    async fn failing_engine_errors() {
        let e = FailingEngine;
        assert!(e
            .complete(Completion {
                system: "s",
                user: "u"
            })
            .await
            .is_err());
    }

    #[test]
    fn rig_engine_builds_from_config() {
        let cfg = ModelConfig {
            base_url: "http://127.0.0.1:9/v1".into(),
            model: "qwen4-35b-a3b".into(),
            api_key: None,
            temperature: 0.7,
            max_tokens: 2048,
        };
        // Construction only; no network involved.
        assert!(RigEngine::new(&cfg).is_ok());
    }
}
