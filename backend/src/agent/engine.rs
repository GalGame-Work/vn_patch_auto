// SPDX-License-Identifier: MPL-2.0
// License terms: https://www.mozilla.org/MPL/2.0/

//! Agent 任务引擎。
//!
//! 职责：任务领取、运行时选择、提示词构建、错误映射、并发限制、启动恢复与终态持久化。
//! 具体“下一步做什么”由 Runtime 中的模型决定；这里只做确定性控制。

use super::{
    journal, prompt, review,
    runtime::{self, AgentContext, AgentRuntime, RuntimeError, RuntimeOutcome, RuntimeRequest},
};
use crate::{
    state::AppState,
    tools::{self, PermissionProfile},
};
use serde_json::{json, Value};
use sqlx::Row;
use std::sync::Arc;
use tracing::{info, warn};

const SUMMARY_LIMIT: usize = 8_000;

/// 启动恢复：把上次进程退出时仍标记为 running 的任务重新排队。
pub fn start(state: &AppState) {
    let state = state.clone();
    tokio::spawn(async move {
        recover(&state).await;
    });
}

pub async fn recover(state: &AppState) {
    if let Err(error) = sqlx::query(
        "UPDATE agent_tasks SET state='queued',updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE state='running'",
    )
    .execute(&state.db)
    .await
    {
        warn!("恢复运行中任务失败：{error}");
        return;
    }
    let rows = match sqlx::query(
        "SELECT id FROM agent_tasks WHERE state='queued' ORDER BY created_at LIMIT 100",
    )
    .fetch_all(&state.db)
    .await
    {
        Ok(rows) => rows,
        Err(error) => {
            warn!("读取待恢复任务失败：{error}");
            return;
        }
    };
    if !rows.is_empty() {
        info!("恢复 {} 个排队任务", rows.len());
    }
    for row in rows {
        spawn(state.clone(), row.get::<String, _>("id"));
    }
}

/// 并发受限地启动任务。任务状态由 `claim` 原子领取，重复启动不会重复执行。
pub fn spawn(state: AppState, task_id: String) {
    tokio::spawn(async move {
        let _permit = state.tasks.acquire().await;
        let Some(token) = claim(&state, &task_id).await else {
            return;
        };
        run_claimed(&state, &task_id, &token).await;
        state.tasks.finish(&task_id);
    });
}

async fn claim(state: &AppState, task_id: &str) -> Option<String> {
    let updated = sqlx::query(
        "UPDATE agent_tasks
         SET state='running',started_at=strftime('%Y-%m-%dT%H:%M:%fZ','now'),
             finished_at=NULL,error=NULL,updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now')
         WHERE id=? AND state='queued'",
    )
    .bind(task_id)
    .execute(&state.db)
    .await
    .ok()?;
    if updated.rows_affected() == 0 {
        return None;
    }
    sqlx::query_scalar("SELECT started_at FROM agent_tasks WHERE id=?")
        .bind(task_id)
        .fetch_optional(&state.db)
        .await
        .ok()
        .flatten()
}

async fn run_claimed(state: &AppState, task_id: &str, token: &str) {
    let started = std::time::Instant::now();
    const MAX_TASK_RETRIES: u32 = 2;
    let mut attempt = 0u32;
    let outcome = loop {
        match execute(state, task_id, token).await {
            Ok(outcome) => break Ok(outcome),
            Err(error) if error.retryable && attempt < MAX_TASK_RETRIES => {
                attempt += 1;
                let _ = journal::append_event(
                    &state.db,
                    task_id,
                    "retry",
                    &json!({
                        "attempt": attempt,
                        "max_retries": MAX_TASK_RETRIES,
                        "code": error.code,
                        "message": error.message,
                    }),
                )
                .await;
                tokio::time::sleep(std::time::Duration::from_millis(
                    1_000u64 * (1u64 << attempt),
                ))
                .await;
                continue;
            }
            Err(error) => break Err(error),
        }
    };
    match outcome {
        Ok(outcome) => {
            if let Err(error) = persist_outcome(state, task_id, token, outcome).await {
                warn!(task_id, "写入任务结果失败：{error}");
            }
        }
        Err(error) => {
            if let Err(persist_error) = persist_error(state, task_id, token, error).await {
                warn!(task_id, "写入任务错误失败：{persist_error}");
            }
        }
    }
    let _ = journal::append_event(
        &state.db,
        task_id,
        "engine",
        &json!({"elapsed_ms": started.elapsed().as_millis() as u64}),
    )
    .await;
}

async fn execute(
    state: &AppState,
    task_id: &str,
    token: &str,
) -> Result<RuntimeOutcome, RuntimeError> {
    let row = sqlx::query(
        "SELECT runtime,model,goal,kind,input_json FROM agent_tasks WHERE id=? AND started_at=?",
    )
    .bind(task_id)
    .bind(token)
    .fetch_optional(&state.db)
    .await
    .map_err(|_| RuntimeError::new("db_error", "读取任务失败"))?
    .ok_or_else(|| RuntimeError::new("task_not_found", "任务不存在或已重新开始"))?;

    let runtime_kind = row.get::<String, _>("runtime");
    let task_model: Option<String> = row.get("model");
    let goal: String = row.get("goal");
    let kind: String = row.get("kind");
    let input_json: String = row.get("input_json");

    let built = prompt::build(state, task_id)
        .await
        .map_err(|message| RuntimeError::new("prompt_error", message))?;
    let request = RuntimeRequest {
        system: built.system,
        user: built.user,
        tools: tools::specs(&PermissionProfile::ingest()),
        model: runtime::selected_model(&state.cfg.agent, task_model.as_deref()),
    };
    let runtime: Arc<dyn AgentRuntime> = match runtime_kind.as_str() {
        "opencode" => Arc::new(super::opencode::OpenCodeRuntime),
        "native" => Arc::new(super::native::NativeRuntime),
        _ => runtime::build(&state.cfg.agent),
    };
    let _ = journal::append_event(
        &state.db,
        task_id,
        "engine",
        &json!({
            "event": "start",
            "runtime": runtime.name(),
            "model": request.model,
            "kind": kind,
            "goal": goal,
            "input": serde_json::from_str::<Value>(&input_json).unwrap_or(Value::Null),
        }),
    )
    .await;

    let cancel = state.tasks.begin(task_id);
    if state.tasks.is_cancelled(task_id) {
        return Err(RuntimeError::new("cancelled", "任务在启动前已被取消"));
    }
    let context = AgentContext {
        state,
        task_id,
        request,
        profile: PermissionProfile::ingest(),
        cancel,
    };
    runtime.run(context).await
}

async fn persist_outcome(
    state: &AppState,
    task_id: &str,
    token: &str,
    outcome: RuntimeOutcome,
) -> Result<(), sqlx::Error> {
    let current: Option<String> =
        sqlx::query_scalar("SELECT state FROM agent_tasks WHERE id=? AND started_at=?")
            .bind(task_id)
            .bind(token)
            .fetch_optional(&state.db)
            .await?;
    let Some(current) = current else {
        return Ok(());
    };
    let review_id: Option<String> = sqlx::query_scalar(
        "SELECT id FROM agent_reviews WHERE task_id=? AND state='pending' LIMIT 1",
    )
    .bind(task_id)
    .fetch_optional(&state.db)
    .await?;

    let summary: String = outcome.summary.chars().take(SUMMARY_LIMIT).collect();
    let usage_json = serde_json::to_string(&outcome.usage).unwrap_or_else(|_| "{}".to_owned());
    let (next_state, error, finished) = match outcome.status.as_str() {
        "needs_review" if review_id.is_some() => ("waiting_review".to_owned(), None, false),
        "needs_review" => (
            "failed".to_owned(),
            Some("Agent 声明需要审核，但没有提交任何归档方案".to_owned()),
            true,
        ),
        "blocked" => ("failed".to_owned(), Some(summary.clone()), true),
        "rejected" => ("rejected".to_owned(), None, true),
        "cancelled" => ("cancelled".to_owned(), None, true),
        "completed" if review_id.is_some() => ("waiting_review".to_owned(), None, false),
        "completed" => (
            "failed".to_owned(),
            Some("Agent 未提交归档方案就声明完成；任务需要重新运行".to_owned()),
            true,
        ),
        _ => (
            "failed".to_owned(),
            Some(format!("运行时返回了无法识别的状态：{}", outcome.status)),
            true,
        ),
    };
    // plan.submit 已在事务内把任务置为 waiting_review；这里不得把它覆盖回 running。
    let next_state = if current == "waiting_review" && next_state != "failed" {
        "waiting_review".to_owned()
    } else {
        next_state
    };

    let finished_expr = if finished && next_state != "waiting_review" {
        "strftime('%Y-%m-%dT%H:%M:%fZ','now')"
    } else {
        "finished_at"
    };
    sqlx::query(&format!(
        "UPDATE agent_tasks SET state=?,usage_json=?,result_json=json_set(COALESCE(result_json,'{{}}'),'$.summary',?),error=?,finished_at={finished_expr},updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=? AND started_at=?"
    ))
    .bind(&next_state)
    .bind(&usage_json)
    .bind(&summary)
    .bind(&error)
    .bind(task_id)
    .bind(token)
    .execute(&state.db)
    .await?;

    let _ = journal::append_event(
        &state.db,
        task_id,
        "result",
        &json!({
            "status": next_state,
            "summary": summary,
            "final_text": outcome.final_text,
            "usage": outcome.usage,
            "review_id": review_id,
        }),
    )
    .await;

    if next_state == "waiting_review" {
        review::maybe_auto_publish(state, task_id).await;
    }
    Ok(())
}

async fn persist_error(
    state: &AppState,
    task_id: &str,
    token: &str,
    error: RuntimeError,
) -> Result<(), sqlx::Error> {
    let (next_state, clear_error, finished) = match error.code.as_str() {
        "paused" => ("paused", true, false),
        "cancelled" | "task_not_found" => ("cancelled", true, true),
        _ => ("failed", false, true),
    };
    let message = if clear_error {
        None
    } else {
        Some(format!("{}: {}", error.code, error.message))
    };
    let finished_expr = if finished {
        "strftime('%Y-%m-%dT%H:%M:%fZ','now')"
    } else {
        "finished_at"
    };
    sqlx::query(&format!(
        "UPDATE agent_tasks SET state=?,error=?,finished_at={finished_expr},updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=? AND started_at=?"
    ))
    .bind(next_state)
    .bind(&message)
    .bind(task_id)
    .bind(token)
    .execute(&state.db)
    .await?;
    let _ = journal::append_event(
        &state.db,
        task_id,
        "error",
        &json!({
            "state": next_state,
            "code": error.code,
            "message": error.message,
            "retryable": error.retryable,
        }),
    )
    .await;
    Ok(())
}

/// 人工暂停：立即让运行时退出，但保留可恢复状态。
pub async fn pause(state: &AppState, task_id: &str) -> Result<(), String> {
    let updated = sqlx::query(
        "UPDATE agent_tasks SET state='paused',updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=? AND state IN ('queued','running','waiting_review')",
    )
    .bind(task_id)
    .execute(&state.db)
    .await
    .map_err(|_| "暂停任务失败".to_owned())?;
    if updated.rows_affected() == 0 {
        return Err("任务不在可暂停状态".into());
    }
    state.tasks.cancel(task_id);
    let _ = journal::append_event(&state.db, task_id, "control", &json!({"action":"pause"})).await;
    Ok(())
}

/// 人工恢复：重新排队，沿用已有证据与人工指令。
pub async fn resume(state: &AppState, task_id: &str) -> Result<(), String> {
    let updated = sqlx::query(
        "UPDATE agent_tasks SET state='queued',error=NULL,updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=? AND state IN ('paused','queued','failed')",
    )
    .bind(task_id)
    .execute(&state.db)
    .await
    .map_err(|_| "恢复任务失败".to_owned())?;
    if updated.rows_affected() == 0 {
        return Err("任务不在可恢复状态".into());
    }
    state.tasks.finish(task_id);
    let _ = journal::append_event(&state.db, task_id, "control", &json!({"action":"resume"})).await;
    spawn(state.clone(), task_id.to_owned());
    Ok(())
}

pub async fn cancel(state: &AppState, task_id: &str) -> Result<(), String> {
    let updated = sqlx::query(
        "UPDATE agent_tasks SET state='cancelled',finished_at=strftime('%Y-%m-%dT%H:%M:%fZ','now'),updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=? AND state NOT IN ('succeeded','cancelled','rejected')",
    )
    .bind(task_id)
    .execute(&state.db)
    .await
    .map_err(|_| "取消任务失败".to_owned())?;
    if updated.rows_affected() == 0 {
        return Err("任务已处于终态".into());
    }
    state.tasks.cancel(task_id);
    let _ = journal::append_event(&state.db, task_id, "control", &json!({"action":"cancel"})).await;
    Ok(())
}

pub async fn rerun(state: &AppState, task_id: &str) -> Result<(), String> {
    let review_state: Option<String> =
        sqlx::query_scalar("SELECT state FROM agent_reviews WHERE task_id=?")
            .bind(task_id)
            .fetch_optional(&state.db)
            .await
            .map_err(|_| "读取审核状态失败".to_owned())?;
    if review_state.as_deref() == Some("approved") {
        return Err("任务已审核通过，不能重跑；如需更新请创建新任务".into());
    }
    let updated = sqlx::query(
        "UPDATE agent_tasks SET state='queued',step=0,error=NULL,result_json=NULL,usage_json='{}',started_at=NULL,finished_at=NULL,updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=? AND state IN ('queued','paused','failed','cancelled','waiting_review','succeeded')",
    )
    .bind(task_id)
    .execute(&state.db)
    .await
    .map_err(|_| "重跑任务失败".to_owned())?;
    if updated.rows_affected() == 0 {
        return Err("任务不在可重跑状态".into());
    }
    state.tasks.finish(task_id);
    let _ = journal::append_event(&state.db, task_id, "control", &json!({"action":"rerun"})).await;
    spawn(state.clone(), task_id.to_owned());
    Ok(())
}

pub async fn append_instruction(
    state: &AppState,
    task_id: &str,
    instruction: &str,
) -> Result<(), String> {
    let instruction = instruction.trim();
    if instruction.is_empty() || instruction.chars().count() > 4_000 {
        return Err("指令不能为空且不能超过 4000 字符".into());
    }
    let updated = sqlx::query(
        "UPDATE agent_tasks SET instructions=CASE WHEN instructions='' THEN ? ELSE instructions || '\n' || ? END,updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=? AND state NOT IN ('succeeded','rejected','cancelled')",
    )
    .bind(instruction)
    .bind(instruction)
    .bind(task_id)
    .execute(&state.db)
    .await
    .map_err(|_| "追加指令失败".to_owned())?;
    if updated.rows_affected() == 0 {
        return Err("任务已结束，无法追加指令".into());
    }
    let _ = journal::append_event(
        &state.db,
        task_id,
        "instruction",
        &json!({"instruction": instruction}),
    )
    .await;
    // 暂停中的任务收到指令后不自动继续，由人工点击恢复。
    Ok(())
}
