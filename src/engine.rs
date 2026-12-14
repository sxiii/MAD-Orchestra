//! Engine abstraction: a trait with a real (rig-core over the OpenAI-compatible
//! MAD-Engine endpoint, optional SSE streaming) implementation, a registry for
//! remote nodes, and mocks for tests.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;

use anyhow::{anyhow, Context, Result};
use rig_core::completion::{CompletionRequest, Message};
use rig_core::providers::openai::OpenAIConfig;
use rig_core::streaming::{Item, StreamEvent};
use rig_core::wire::Secret;
use tracing::trace;

use crate::config::{ModelConfig, NodeConfig};
use crate::types::AgentResult;

/// One completion request: system prompt, user prompt, and optional
/// per-request generation overrides.
#[derive(Debug, Clone, Default)]
pub struct Completion<'a> {
    pub system: &'a str,
    pub user: &'a str,
    pub temperature: Option<f64>,
    pub max_tokens: Option<u64>,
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
/// with JSON-schema structured output and optional SSE streaming.
#[derive(Debug)]
pub struct RigEngine {
    model: rig_core::driver::Model<
        rig_core::providers::openai::wire::Chat,
        rig_core::http_client::DynHttpClient,
    >,
    temperature: f64,
    max_tokens: u64,
    streaming: bool,
    schema: rig_core::schemars::Schema,
}

impl RigEngine {
    pub fn new(cfg: &ModelConfig) -> Result<Self> {
        Self::from_parts(&cfg.base_url, cfg.api_key.as_deref(), cfg.streaming, cfg)
    }

    fn from_parts(
        base_url: &str,
        api_key: Option<&str>,
        streaming: bool,
        cfg: &ModelConfig,
    ) -> Result<Self> {
        let key = api_key.unwrap_or("local");
        let openai = OpenAIConfig::new(Secret::from(key))
            .with_base_url(base_url.to_string())
            .client();
        Ok(Self {
            model: openai.chat(cfg.model.clone()),
            temperature: cfg.temperature,
            max_tokens: cfg.max_tokens,
            streaming,
            schema: rig_core::schemars::schema_for!(AgentResult),
        })
    }

    fn request(&self, req: &Completion<'_>) -> CompletionRequest {
        CompletionRequest::new(req.user)
            .message(Message::system(req.system))
            .output_schema(Some(self.schema.clone()))
            .temperature(req.temperature.unwrap_or(self.temperature))
            .max_tokens(req.max_tokens.unwrap_or(self.max_tokens))
    }
}

impl Engine for RigEngine {
    fn complete<'a>(
        &'a self,
        req: Completion<'a>,
    ) -> Pin<Box<dyn Future<Output = Result<CompletionOut>> + Send + 'a>> {
        Box::pin(async move {
            if self.streaming {
                self.complete_streaming(&req).await
            } else {
                self.complete_oneshot(&req).await
            }
        })
    }
}

impl RigEngine {
    async fn complete_oneshot(&self, req: &Completion<'_>) -> Result<CompletionOut> {
        let response = self
            .model
            .call(self.request(req))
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
    }

    /// Stream the reply, logging fragments as they arrive, then fold for
    /// usage. The folded response is the source of truth for text.
    async fn complete_streaming(&self, req: &Completion<'_>) -> Result<CompletionOut> {
        let mut stream = self
            .model
            .stream(self.request(req))
            .context("starting MAD-Engine stream")?;
        use futures_util::StreamExt;
        while let Some(item) = stream.next().await {
            match item {
                Ok(Item::Event(StreamEvent::Text { text, .. })) => {
                    trace!(fragment = %text, "engine stream fragment");
                }
                Ok(Item::Event(StreamEvent::Reasoning { .. })) => {}
                Ok(_) => {}
                Err(e) => return Err(anyhow!(e)).context("MAD-Engine stream"),
            }
        }
        let response = stream.finish().await.context("folding MAD-Engine stream")?;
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
    }
}

/// Engines by node: the local MAD-Engine plus any remote nodes from config.
/// Stages select a node via `role@node` / agent selection.
#[derive(Debug)]
pub struct EngineRegistry<E: Engine> {
    local: E,
    nodes: BTreeMap<String, E>,
}

impl<E: Engine> EngineRegistry<E> {
    pub fn new(local: E, nodes: BTreeMap<String, E>) -> Self {
        Self { local, nodes }
    }

    /// Build the registry from config: one RigEngine per declared node.
    pub fn from_config(
        model: &ModelConfig,
        node_configs: &BTreeMap<String, NodeConfig>,
    ) -> Result<EngineRegistry<RigEngine>> {
        let local = RigEngine::new(model)?;
        let mut nodes = BTreeMap::new();
        for (name, node) in node_configs {
            let cfg = ModelConfig {
                // Validated at config load: base_url is set here or via
                // MAD_NODE_<NAME>_URL.
                base_url: node.base_url.clone().unwrap_or_default(),
                model: model.model.clone(),
                api_key: node.api_key.clone().or_else(|| model.api_key.clone()),
                temperature: model.temperature,
                max_tokens: model.max_tokens,
                streaming: node.streaming,
                timeout_secs: model.timeout_secs,
            };
            nodes.insert(name.clone(), RigEngine::new(&cfg)?);
        }
        Ok(EngineRegistry::new(local, nodes))
    }

    /// The local engine (tests / single-node runs).
    pub fn local(&self) -> &E {
        &self.local
    }

    /// Engine for an optional node name; `None` means the local engine.
    pub fn get(&self, node: Option<&str>) -> Result<&E> {
        match node {
            None => Ok(&self.local),
            Some(name) => self
                .nodes
                .get(name)
                .ok_or_else(|| anyhow!("unknown engine node `{name}`")),
        }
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

/// Engine that fails its first `failures` calls, then succeeds (retry tests).
#[derive(Debug)]
pub struct FlakyEngine {
    failures: std::sync::atomic::AtomicUsize,
    fail_until: usize,
}

impl FlakyEngine {
    pub fn new(fail_until: usize) -> Self {
        Self {
            failures: Default::default(),
            fail_until,
        }
    }
}

impl Engine for FlakyEngine {
    fn complete<'a>(
        &'a self,
        _req: Completion<'a>,
    ) -> Pin<Box<dyn Future<Output = Result<CompletionOut>> + Send + 'a>> {
        let n = self
            .failures
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Box::pin(async move {
            if n < self.fail_until {
                Err(anyhow!("transient engine failure"))
            } else {
                Ok(CompletionOut {
                    text: r#"{"summary":"recovered"}"#.into(),
                    prompt_tokens: None,
                    completion_tokens: None,
                })
            }
        })
    }
}

/// Mock engine that flips a shared flag once its first completion ran —
/// stands in for the SIGINT handler in graceful-stop tests.
#[derive(Debug)]
pub struct StoppingEngine {
    inner: MockEngine,
    flag: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl StoppingEngine {
    pub fn new(flag: std::sync::Arc<std::sync::atomic::AtomicBool>) -> Self {
        Self {
            inner: MockEngine::default(),
            flag,
        }
    }

    pub fn call_count(&self) -> usize {
        self.inner.call_count()
    }
}

impl Engine for StoppingEngine {
    fn complete<'a>(
        &'a self,
        req: Completion<'a>,
    ) -> Pin<Box<dyn Future<Output = Result<CompletionOut>> + Send + 'a>> {
        let fut = self.inner.complete(req);
        Box::pin(async move {
            let out = fut.await?;
            self.flag.store(true, std::sync::atomic::Ordering::Relaxed);
            Ok(out)
        })
    }
}

/// Engine that sleeps before answering (`--stage-timeout` tests): the call
/// takes `delay`, so a short per-stage budget times it out.
#[derive(Debug)]
pub struct SlowEngine {
    delay: std::time::Duration,
    calls: std::sync::atomic::AtomicUsize,
}

impl SlowEngine {
    pub fn new(delay: std::time::Duration) -> Self {
        Self {
            delay,
            calls: Default::default(),
        }
    }

    pub fn call_count(&self) -> usize {
        self.calls.load(std::sync::atomic::Ordering::Relaxed)
    }
}

impl Engine for SlowEngine {
    fn complete<'a>(
        &'a self,
        _req: Completion<'a>,
    ) -> Pin<Box<dyn Future<Output = Result<CompletionOut>> + Send + 'a>> {
        self.calls
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Box::pin(async move {
            tokio::time::sleep(self.delay).await;
            Ok(CompletionOut {
                text: r#"{"summary":"slow result"}"#.into(),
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
                user: "u",
                ..Default::default()
            })
            .await
            .unwrap();
        assert!(first.text.contains("\"a\""));
        let second = e
            .complete(Completion {
                user: "u",
                ..Default::default()
            })
            .await
            .unwrap();
        assert!(second.text.contains("mock result"));
        assert_eq!(e.call_count(), 2);
    }

    #[tokio::test]
    async fn flaky_engine_recovers() {
        let e = FlakyEngine::new(2);
        for _ in 0..2 {
            assert!(e
                .complete(Completion {
                    user: "u",
                    ..Default::default()
                })
                .await
                .is_err());
        }
        assert!(e
            .complete(Completion {
                user: "u",
                ..Default::default()
            })
            .await
            .is_ok());
    }

    #[tokio::test]
    async fn failing_engine_errors() {
        let e = FailingEngine;
        assert!(e
            .complete(Completion {
                user: "u",
                ..Default::default()
            })
            .await
            .is_err());
    }

    #[test]
    fn registry_routes_nodes() {
        let reg = EngineRegistry::new(
            MockEngine::default(),
            [("box2".to_string(), MockEngine::default())]
                .into_iter()
                .collect(),
        );
        assert!(reg.get(None).is_ok());
        assert!(reg.get(Some("box2")).is_ok());
        assert!(reg.get(Some("ghost")).is_err());
    }

    #[test]
    fn rig_engine_builds_from_config() {
        let cfg = ModelConfig {
            base_url: "http://127.0.0.1:9/v1".into(),
            model: "qwen4-35b-a3b".into(),
            api_key: None,
            temperature: 0.7,
            max_tokens: 2048,
            streaming: false,
            timeout_secs: None,
        };
        // Construction only; no network involved.
        assert!(RigEngine::new(&cfg).is_ok());
        let streaming_cfg = ModelConfig {
            streaming: true,
            ..cfg
        };
        assert!(RigEngine::new(&streaming_cfg).is_ok());
    }
}
