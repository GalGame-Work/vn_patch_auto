// SPDX-License-Identifier: MPL-2.0
// License terms: https://www.mozilla.org/MPL/2.0/

//! Runtime Adapter 抽象。
//! 业务逻辑只依赖 `AgentRuntime`，因此可以切换 Rust 原生循环或 OpenCode 等成熟运行时，
//! 而不会把领域模型绑定到某个模型供应商。

use crate::{
    config::{AgentConfig, RuntimeKind},
    state::AppState,
    tools::{PermissionProfile, ToolSpecView},
};
use async_trait::async_trait;
use serde::Serialize;
use serde_json::Value;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

#[derive(Debug, Clone)]
pub struct RuntimeRequest {
    pub system: String,
    pub user: String,
    pub tools: Vec<ToolSpecView>,
    pub model: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct RuntimeUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub total_tokens: u64,
    pub model_calls: u64,
    pub cost_usd: f64,
    pub steps: u64,
    pub tool_calls: u64,
}

impl RuntimeUsage {
    pub fn merge(&mut self, other: &RuntimeUsage) {
        self.input_tokens = self.input_tokens.saturating_add(other.input_tokens);
        self.output_tokens = self.output_tokens.saturating_add(other.output_tokens);
        self.total_tokens = self.total_tokens.saturating_add(other.total_tokens);
        self.model_calls = self.model_calls.saturating_add(other.model_calls);
        self.cost_usd += other.cost_usd;
    }
}

#[derive(Debug, Clone)]
pub struct RuntimeOutcome {
    /// completed / needs_review / blocked / rejected
    pub status: String,
    pub summary: String,
    pub usage: RuntimeUsage,
    pub final_text: Option<String>,
}

#[derive(Debug, Clone)]
pub struct RuntimeError {
    pub code: String,
    pub message: String,
    pub retryable: bool,
}

impl RuntimeError {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            retryable: false,
        }
    }

    pub fn retryable(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            retryable: true,
        }
    }
}

pub struct AgentContext<'a> {
    pub state: &'a AppState,
    pub task_id: &'a str,
    pub run_id: &'a str,
    pub request: RuntimeRequest,
    pub profile: PermissionProfile,
    pub cancel: Arc<AtomicBool>,
}

impl AgentContext<'_> {
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }
}

#[async_trait]
pub trait AgentRuntime: Send + Sync {
    fn name(&self) -> &'static str;
    async fn run(&self, ctx: AgentContext<'_>) -> Result<RuntimeOutcome, RuntimeError>;
}

/// 根据配置选择运行时。模型未配置时仍然创建对象，让任务以明确错误失败，
/// 而不是在启动阶段拒绝服务。
pub fn build(cfg: &AgentConfig) -> Arc<dyn AgentRuntime> {
    match cfg.runtime {
        RuntimeKind::Native => Arc::new(super::native::NativeRuntime),
        RuntimeKind::OpenCode => Arc::new(super::opencode::OpenCodeRuntime),
    }
}

pub fn selected_model(cfg: &AgentConfig, runtime: &str, task_model: Option<&str>) -> String {
    task_model
        .map(str::to_owned)
        .or_else(|| match runtime {
            "opencode" => cfg.opencode.model.clone().or_else(|| cfg.model.clone()),
            _ => cfg.model.clone(),
        })
        .unwrap_or_else(|| "unknown".into())
}

pub fn estimate_tokens(text: &str) -> u64 {
    // 粗略估算：中文约 1 token/字，英文约 1 token/4 字符。这里取偏保守的 1/2，
    // 只用于预算保护，而不是计费。
    (text.chars().count() as u64).div_ceil(2)
}

/// 把 OpenAI 返回的 usage 转成内部结构。
pub fn usage_from_json(value: &Value) -> RuntimeUsage {
    RuntimeUsage {
        input_tokens: value
            .get("prompt_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        output_tokens: value
            .get("completion_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        total_tokens: value
            .get("total_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        model_calls: 1,
        cost_usd: value.get("cost").and_then(Value::as_f64).unwrap_or(0.0),
        steps: 0,
        tool_calls: 0,
    }
}
