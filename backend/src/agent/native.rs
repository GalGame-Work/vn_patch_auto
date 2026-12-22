// SPDX-License-Identifier: MPL-2.0
// License terms: https://www.mozilla.org/MPL/2.0/

//! Rust 原生 Agent Runtime：OpenAI 兼容的 Chat Completions + 工具调用循环。
//!
//! 模型负责选择工具、观察结果、调整策略；Rust 负责执行工具、持久化、预算、
//! 循环检测与终止条件。默认运行时不依赖任何厂商 SDK。

use super::{
    journal,
    runtime::{
        estimate_tokens, usage_from_json, AgentContext, AgentRuntime, RuntimeError, RuntimeOutcome,
        RuntimeUsage,
    },
};
use crate::{
    config::{chat_completions_endpoint, EndpointError},
    tools::{canonical_json, PermissionProfile, ToolGateway, FINISH},
};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};
use tracing::warn;

const MAX_RETRIES: usize = 2;

pub struct NativeRuntime;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ChatMessage {
    role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_calls: Option<Vec<ChatToolCall>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_call_id: Option<String>,
}

impl ChatMessage {
    fn system(content: impl Into<String>) -> Self {
        Self {
            role: "system".into(),
            content: Some(content.into()),
            tool_calls: None,
            tool_call_id: None,
        }
    }
    fn user(content: impl Into<String>) -> Self {
        Self {
            role: "user".into(),
            content: Some(content.into()),
            tool_calls: None,
            tool_call_id: None,
        }
    }
    fn assistant(content: Option<String>, tool_calls: Vec<ChatToolCall>) -> Self {
        Self {
            role: "assistant".into(),
            content,
            tool_calls: (!tool_calls.is_empty()).then_some(tool_calls),
            tool_call_id: None,
        }
    }
    fn tool(tool_call_id: String, content: String) -> Self {
        Self {
            role: "tool".into(),
            content: Some(content),
            tool_calls: None,
            tool_call_id: Some(tool_call_id),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ChatToolCall {
    id: String,
    #[serde(rename = "type", default = "function_type")]
    kind: String,
    function: FunctionCall,
}

fn function_type() -> String {
    "function".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct FunctionCall {
    name: String,
    arguments: String,
}

#[derive(Debug, Clone)]
struct Invocation {
    id: String,
    name: String,
    arguments: Value,
    parse_error: Option<String>,
}

struct ModelReply {
    content: Option<String>,
    invocations: Vec<Invocation>,
    usage: RuntimeUsage,
    finish_reason: Option<String>,
}

#[async_trait]
impl AgentRuntime for NativeRuntime {
    fn name(&self) -> &'static str {
        "native"
    }

    async fn run(&self, ctx: AgentContext<'_>) -> Result<RuntimeOutcome, RuntimeError> {
        let cfg = &ctx.state.cfg.agent;
        if cfg.base_url.is_none() || cfg.api_key.is_none() {
            return Err(RuntimeError::new(
                "agent_not_configured",
                "未配置 AGENT_BASE_URL / AGENT_API_KEY；请设置 OpenAI 兼容模型服务",
            ));
        }
        if ctx.request.model.trim().is_empty() || ctx.request.model == "unknown" {
            return Err(RuntimeError::new(
                "agent_not_configured",
                "未配置 AGENT_MODEL；请在任务或环境变量中指定模型",
            ));
        }

        let started = Instant::now();
        let mut usage = RuntimeUsage::default();
        let mut messages = vec![
            ChatMessage::system(ctx.request.system.clone()),
            ChatMessage::user(ctx.request.user.clone()),
        ];
        let mut signature_counts: HashMap<String, u32> = HashMap::new();
        let gateway = ToolGateway {
            state: ctx.state,
            task_id: ctx.task_id,
            run_id: ctx.run_id,
            profile: ctx.profile.clone(),
            cancel: Some(&ctx.cancel),
        };
        let tools = tool_payload(&ctx.request.tools);
        let tool_schema_tokens = estimate_tokens(&canonical_json(&tools));

        let mut step = 0u32;
        let mut tool_count = 0u32;
        let mut nudges = 0u32;
        loop {
            check_control(&ctx).await?;
            let mut estimated_tokens = estimate_messages(&messages) + tool_schema_tokens;
            if estimated_tokens > ctx.state.cfg.agent.context_window as u64 {
                // 旧工具结果优先压缩；完整结果仍保存在 agent_tool_calls 审计表。
                compact_old_tool_results(&mut messages, 600);
                estimated_tokens = estimate_messages(&messages) + tool_schema_tokens;
            }
            if ctx.cancelled() {
                return Err(RuntimeError::new("cancelled", "任务已被取消"));
            }
            if step >= ctx.state.cfg.agent.max_steps {
                return Err(RuntimeError::new(
                    "budget_exceeded",
                    format!("模型步骤超过上限 {}", ctx.state.cfg.agent.max_steps),
                ));
            }
            if started.elapsed() > Duration::from_secs(ctx.state.cfg.agent.max_seconds) {
                return Err(RuntimeError::new("budget_exceeded", "任务执行时间超过预算"));
            }
            if estimated_tokens > ctx.state.cfg.agent.token_budget {
                return Err(RuntimeError::new(
                    "budget_exceeded",
                    "任务上下文 token 估算超过预算",
                ));
            }
            if estimated_tokens > ctx.state.cfg.agent.context_window as u64 {
                return Err(RuntimeError::new(
                    "budget_exceeded",
                    "任务上下文超过模型窗口上限",
                ));
            }
            if ctx.state.cfg.agent.max_cost_usd > 0.0
                && usage.cost_usd > ctx.state.cfg.agent.max_cost_usd
            {
                return Err(RuntimeError::new("budget_exceeded", "任务成本超过预算"));
            }

            let reply = complete(&ctx, &messages, &tools).await?;
            step += 1;
            usage.merge(&reply.usage);
            journal::set_step(&ctx.state.db, ctx.task_id, ctx.run_id, step as i64)
                .await
                .map_err(|_| RuntimeError::new("db_error", "写入任务步骤失败"))?;
            let calls_json = reply
                .invocations
                .iter()
                .map(|invocation| {
                    json!({
                        "name": invocation.name,
                        "arguments": invocation.arguments,
                        "parse_error": invocation.parse_error,
                        "id": invocation.id,
                    })
                })
                .collect::<Vec<_>>();
            let _ = journal::model_step(
                &ctx.state.db,
                ctx.task_id,
                reply.content.as_deref(),
                &Value::Array(calls_json),
                &json!({
                    "input_tokens": reply.usage.input_tokens,
                    "output_tokens": reply.usage.output_tokens,
                    "total_tokens": reply.usage.total_tokens,
                }),
            )
            .await;

            if reply.finish_reason.as_deref() == Some("length") {
                warn!(task_id = %ctx.task_id, "模型输出触达长度上限，结果可能被截断");
            }

            if reply.invocations.is_empty() {
                let content = reply.content.unwrap_or_default();
                if content.trim().is_empty() {
                    return Err(RuntimeError::new(
                        "empty_model_response",
                        "模型既没有返回文本，也没有调用工具",
                    ));
                }
                // 模型只返回文本并不等于任务完成：必须显式调用 agent.finish。
                // 这里给出有限次纠正机会，避免把网关错误或闲聊当成最终结果。
                nudges += 1;
                if nudges > 2 {
                    return Err(RuntimeError::new(
                        "missing_finish",
                        format!(
                            "模型连续 {} 次只返回文本而没有调用工具，也没有调用 agent.finish；最后文本：{}",
                            nudges,
                            content.trim()
                        ),
                    ));
                }
                messages.push(ChatMessage::user(
                    "请继续完成任务。不要向用户请求确认或说“继续”。\
                     如果需要更多信息，请调用工具；如果已经提交归档方案，或确认无法处理，\
                     必须调用 agent.finish 并给出 status 与 summary。",
                ));
                continue;
            }

            let chat_calls = reply
                .invocations
                .iter()
                .map(|invocation| ChatToolCall {
                    id: invocation.id.clone(),
                    kind: "function".into(),
                    function: FunctionCall {
                        name: invocation.name.clone(),
                        arguments: canonical_json(&invocation.arguments),
                    },
                })
                .collect::<Vec<_>>();
            messages.push(ChatMessage::assistant(reply.content.clone(), chat_calls));

            for invocation in &reply.invocations {
                if invocation.name == FINISH {
                    let status = invocation
                        .arguments
                        .get("status")
                        .and_then(Value::as_str)
                        .unwrap_or("completed")
                        .to_owned();
                    let summary = invocation
                        .arguments
                        .get("summary")
                        .and_then(Value::as_str)
                        .unwrap_or("Agent 未提供总结")
                        .trim()
                        .to_owned();
                    let (db_status, review_id) = finish_status(ctx.state, ctx.task_id).await;
                    let final_status = if db_status == "needs_review"
                        && !matches!(status.as_str(), "blocked" | "rejected")
                    {
                        "needs_review".to_owned()
                    } else {
                        normalize_status(&status)
                    };
                    let _ = review_id;
                    usage.steps = step as u64;
                    usage.tool_calls = tool_count as u64;
                    return Ok(RuntimeOutcome {
                        status: final_status,
                        summary,
                        usage,
                        final_text: None,
                    });
                }

                tool_count += 1;
                if tool_count > ctx.state.cfg.agent.max_tool_calls {
                    return Err(RuntimeError::new(
                        "budget_exceeded",
                        format!(
                            "工具调用次数超过上限 {}",
                            ctx.state.cfg.agent.max_tool_calls
                        ),
                    ));
                }

                let signature = format!(
                    "{}:{}",
                    invocation.name,
                    canonical_json(&invocation.arguments)
                );
                let count = signature_counts.entry(signature).or_insert(0);
                *count += 1;
                if *count > 3 {
                    return Err(RuntimeError::new(
                        "loop_detected",
                        format!("检测到重复工具调用循环：{}", invocation.name),
                    ));
                }

                let outcome = if let Some(error) = &invocation.parse_error {
                    let failure = json!({
                        "ok": false,
                        "data": null,
                        "evidence": [],
                        "warnings": [],
                        "error": {
                            "code": "invalid_tool_arguments",
                            "message": format!("工具参数不是合法 JSON：{error}"),
                            "retryable": true
                        }
                    });
                    let _ = journal::record_tool_call(
                        &ctx.state.db,
                        ctx.task_id,
                        &invocation.name,
                        &invocation.arguments,
                        &failure,
                        false,
                        Some("invalid_tool_arguments"),
                        0,
                        None,
                    )
                    .await;
                    failure
                } else {
                    gateway
                        .invoke(&invocation.name, invocation.arguments.clone())
                        .await
                        .as_value()
                };
                let compact =
                    compact_tool_result(&outcome, ctx.state.cfg.agent.max_tool_result_chars);
                messages.push(ChatMessage::tool(invocation.id.clone(), compact));
            }
        }
    }
}

fn estimate_messages(messages: &[ChatMessage]) -> u64 {
    messages
        .iter()
        .map(|message| {
            let mut total = estimate_tokens(message.content.as_deref().unwrap_or(""));
            if let Some(calls) = &message.tool_calls {
                for call in calls {
                    total += estimate_tokens(&call.function.name);
                    total += estimate_tokens(&call.function.arguments);
                }
            }
            total
        })
        .sum()
}

/// 将较早的工具结果压缩到短摘要，保留最近一次完整结果用于推理。
/// 完整结果始终在 agent_tool_calls 审计日志中，不因上下文压缩而丢失。
fn compact_old_tool_results(messages: &mut [ChatMessage], limit: usize) {
    let last_tool = messages.iter().rposition(|message| message.role == "tool");
    for (index, message) in messages.iter_mut().enumerate() {
        if message.role != "tool" || Some(index) == last_tool {
            continue;
        }
        if let Some(content) = &mut message.content {
            if content.chars().count() > limit {
                let short: String = content.chars().take(limit).collect();
                *content = format!("{short}\n…[较早的工具结果已压缩；完整内容见任务审计日志]");
            }
        }
    }
}

fn compact_tool_result(value: &Value, limit: usize) -> String {
    let raw = canonical_json(value);
    let chars = raw.chars().count();
    if chars <= limit {
        return raw;
    }
    let short: String = raw.chars().take(limit).collect();
    format!(
        "{short}\n…[工具结果已截断：原始 {chars} 字符，仅向模型保留前 {limit} 字符；完整结果已写入审计日志]"
    )
}

async fn check_control(ctx: &AgentContext<'_>) -> Result<(), RuntimeError> {
    let state: Option<String> =
        sqlx::query_scalar("SELECT state FROM agent_tasks WHERE id=? AND run_id=?")
            .bind(ctx.task_id)
            .bind(ctx.run_id)
            .fetch_optional(&ctx.state.db)
            .await
            .map_err(|_| RuntimeError::new("db_error", "读取任务状态失败"))?;
    match state.as_deref() {
        Some("paused") => Err(RuntimeError::new("paused", "任务已暂停")),
        Some("cancelled") => Err(RuntimeError::new("cancelled", "任务已取消")),
        Some("failed") | Some("rejected") => Err(RuntimeError::new("cancelled", "任务已终止")),
        Some(_) => Ok(()),
        None => Err(RuntimeError::new("task_not_found", "任务不存在")),
    }
}

async fn finish_status(state: &crate::state::AppState, task_id: &str) -> (String, Option<String>) {
    let review: Option<String> = sqlx::query_scalar(
        "SELECT id FROM agent_reviews WHERE task_id=? AND state='pending' LIMIT 1",
    )
    .bind(task_id)
    .fetch_optional(&state.db)
    .await
    .ok()
    .flatten();
    match review {
        Some(_) => ("needs_review".into(), review),
        None => ("completed".into(), None),
    }
}

fn normalize_status(value: &str) -> String {
    match value {
        "needs_review" | "blocked" | "rejected" | "completed" => value.to_owned(),
        _ => "completed".into(),
    }
}

fn tool_payload(tools: &[crate::tools::ToolSpecView]) -> Value {
    Value::Array(
        tools
            .iter()
            .map(|tool| {
                json!({
                    "type": "function",
                    "function": {
                        "name": tool.name,
                        "description": tool.description,
                        "parameters": tool.parameters,
                    }
                })
            })
            .collect(),
    )
}

async fn complete(
    ctx: &AgentContext<'_>,
    messages: &[ChatMessage],
    tools: &Value,
) -> Result<ModelReply, RuntimeError> {
    let cfg = &ctx.state.cfg.agent;
    let base = cfg.base_url.as_deref().unwrap_or_default();
    let endpoint = chat_completions_endpoint(base).map_err(|error| match error {
        EndpointError::Insecure => RuntimeError::new(
            "invalid_model_endpoint",
            "远程模型服务必须使用 HTTPS，或指向本机回环地址",
        ),
        EndpointError::Invalid => RuntimeError::new("invalid_model_endpoint", "模型服务地址无效"),
    })?;
    let api_key = cfg.api_key.as_deref().unwrap_or_default();

    let mut models = vec![ctx.request.model.clone()];
    models.extend(cfg.fallback_models.iter().cloned());
    models.dedup();

    let mut last_error = None;
    for model in models {
        for attempt in 0..=MAX_RETRIES {
            if ctx.cancelled() {
                return Err(RuntimeError::new("cancelled", "任务已被取消"));
            }
            let body = json!({
                "model": model,
                "temperature": cfg.temperature,
                "max_tokens": cfg.max_output_tokens,
                "messages": messages,
                "tools": tools,
                "tool_choice": "auto",
            });
            let response = ctx
                .state
                .http
                .post(endpoint.clone())
                .bearer_auth(api_key)
                .json(&body)
                .timeout(Duration::from_secs(120))
                .send()
                .await;
            let response = match response {
                Ok(response) => response,
                Err(_) => {
                    last_error = Some("模型服务网络请求失败".to_owned());
                    if attempt < MAX_RETRIES {
                        sleep_backoff(attempt).await;
                        continue;
                    }
                    break;
                }
            };
            let status = response.status();
            if status.as_u16() == 429 || status.is_server_error() {
                last_error = Some(format!("模型服务暂时不可用（HTTP {status}）"));
                if attempt < MAX_RETRIES {
                    sleep_backoff(attempt).await;
                    continue;
                }
                break;
            }
            if !status.is_success() {
                let body = response.text().await.unwrap_or_default();
                let snippet: String = body.chars().take(500).collect();
                last_error = Some(format!("模型服务拒绝请求（HTTP {status}）：{snippet}"));
                // 当前模型不可用时继续尝试配置的回退模型；只有所有模型都失败才终止。
                break;
            }
            let value: Value = response.json().await.map_err(|_| {
                RuntimeError::new("invalid_model_response", "模型响应不是合法 JSON")
            })?;
            let reply = parse_reply(&value)?;
            if reply.invocations.is_empty() && is_upstream_interruption(reply.content.as_deref()) {
                last_error = Some("模型服务返回了中断占位文本".to_owned());
                if attempt < MAX_RETRIES {
                    sleep_backoff(attempt).await;
                    continue;
                }
                break;
            }
            return Ok(reply);
        }
    }
    Err(RuntimeError::retryable(
        "model_request_failed",
        last_error.unwrap_or_else(|| "模型服务请求失败".into()),
    ))
}

/// 某些兼容网关在流式连接中断时会以 HTTP 200 返回一段“请继续”的占位文本。
/// 这不是模型输出，更不能被当成任务结论；识别后走重试/回退模型。
fn is_upstream_interruption(content: Option<&str>) -> bool {
    let Some(text) = content else {
        return false;
    };
    ["网络短暂波动", "重发刚才的问题", "请直接说一声"]
        .iter()
        .any(|marker| text.contains(marker))
}

async fn sleep_backoff(attempt: usize) {
    let millis = 500u64 * (1u64 << attempt.min(3));
    tokio::time::sleep(Duration::from_millis(millis)).await;
}

fn parse_reply(value: &Value) -> Result<ModelReply, RuntimeError> {
    let choice = value
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first())
        .ok_or_else(|| RuntimeError::new("invalid_model_response", "模型响应缺少 choices"))?;
    let message = choice
        .get("message")
        .ok_or_else(|| RuntimeError::new("invalid_model_response", "模型响应缺少 message"))?;
    let content = match message.get("content") {
        Some(Value::String(text)) => Some(text.clone()),
        Some(Value::Array(parts)) => Some(
            parts
                .iter()
                .filter_map(|part| {
                    part.get("text")
                        .and_then(Value::as_str)
                        .or_else(|| part.as_str())
                })
                .collect::<Vec<_>>()
                .join(""),
        ),
        _ => None,
    };
    let mut invocations = Vec::new();
    if let Some(calls) = message.get("tool_calls").and_then(Value::as_array) {
        for (index, call) in calls.iter().enumerate() {
            let Some(function) = call.get("function") else {
                continue;
            };
            let Some(name) = function.get("name").and_then(Value::as_str) else {
                continue;
            };
            let id = call
                .get("id")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| format!("call_{index}"));
            let (arguments, parse_error) = match function.get("arguments") {
                Some(Value::String(raw)) => match serde_json::from_str::<Value>(raw) {
                    Ok(value) if value.is_object() => (value, None),
                    Ok(value) => (value, Some("工具参数必须是 JSON 对象".to_owned())),
                    Err(error) => (
                        Value::Object(serde_json::Map::new()),
                        Some(error.to_string()),
                    ),
                },
                Some(value) if value.is_object() => (value.clone(), None),
                Some(Value::Null) | None => (json!({}), None),
                Some(_) => (json!({}), Some("工具参数格式无效".to_owned())),
            };
            invocations.push(Invocation {
                id,
                name: name.to_owned(),
                arguments,
                parse_error,
            });
        }
    }
    let usage = usage_from_json(value.get("usage").unwrap_or(&Value::Null));
    Ok(ModelReply {
        content,
        invocations,
        usage,
        finish_reason: choice
            .get("finish_reason")
            .and_then(Value::as_str)
            .map(str::to_owned),
    })
}

#[allow(dead_code)]
fn _permission_default() -> PermissionProfile {
    PermissionProfile::ingest()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_openai_tool_calls() {
        let value = json!({
            "choices": [{
                "message": {
                    "content": null,
                    "tool_calls": [{
                        "id": "call_1",
                        "type": "function",
                        "function": {"name": "vndb.search", "arguments": "{\"query\":\"月姬\"}"}
                    }]
                },
                "finish_reason": "tool_calls"
            }],
            "usage": {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15}
        });
        let reply = parse_reply(&value).unwrap();
        assert_eq!(reply.invocations.len(), 1);
        assert_eq!(reply.invocations[0].name, "vndb.search");
        assert_eq!(reply.invocations[0].arguments["query"], "月姬");
        assert_eq!(reply.usage.total_tokens, 15);
    }

    #[test]
    fn malformed_arguments_are_surfaced() {
        let value = json!({
            "choices": [{
                "message": {
                    "tool_calls": [{
                        "id": "call_1",
                        "type": "function",
                        "function": {"name": "web.fetch", "arguments": "{not json"}
                    }]
                }
            }]
        });
        let reply = parse_reply(&value).unwrap();
        assert!(reply.invocations[0].parse_error.is_some());
    }
}
