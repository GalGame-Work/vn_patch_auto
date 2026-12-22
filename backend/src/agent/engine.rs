// SPDX-License-Identifier: MPL-2.0
// License terms: https://www.mozilla.org/MPL/2.0/

//! Agent 任务引擎。
//!
//! 职责：任务领取、运行时选择、提示词构建、错误映射、并发限制、启动恢复与终态持久化。
//! 具体“下一步做什么”由 Runtime 中的模型决定；这里只做确定性控制。

use super::{
    journal, prompt,
    runtime::{self, AgentContext, AgentRuntime, RuntimeError, RuntimeOutcome, RuntimeRequest},
};
use crate::{
    state::AppState,
    tools::{self, PermissionProfile},
};
use serde_json::{json, Value};
use sqlx::Row;
use std::sync::Arc;
use tracing::warn;

const SUMMARY_LIMIT: usize = 8_000;

/// 在启动 HTTP 和轮询之前恢复。提交和日志已原子落库时，无需再调用模型。
pub async fn recover(state: &AppState) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE agent_tasks SET state=CASE WHEN EXISTS(SELECT 1 FROM agent_reviews r WHERE r.task_id=agent_tasks.id AND r.state='pending') THEN 'waiting_review' ELSE 'queued' END,run_id=NULL,updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE state IN ('running','queued')")
        .execute(&state.db).await?;
    let ids = sqlx::query_scalar::<_, String>(
        "SELECT id FROM agent_tasks WHERE state='queued' ORDER BY created_at",
    )
    .fetch_all(&state.db)
    .await?;
    for id in ids {
        spawn(state.clone(), id);
    }
    Ok(())
}

pub fn spawn(state: AppState, task_id: String) {
    tokio::spawn(async move {
        let _permit = state.tasks.acquire().await;
        let token = uuid::Uuid::new_v4().to_string();
        state.tasks.begin(&token);
        match claim(&state, &task_id, &token).await {
            Ok(true) => run_claimed(&state, &task_id, &token).await,
            Ok(false) => (),
            Err(error) => warn!(task_id, "领取任务失败：{error}"),
        }
        state.tasks.finish(&token);
    });
}

async fn claim(state: &AppState, task_id: &str, token: &str) -> Result<bool, sqlx::Error> {
    let result=sqlx::query("UPDATE agent_tasks SET state='running',run_id=?,started_at=strftime('%Y-%m-%dT%H:%M:%fZ','now'),finished_at=NULL,error=NULL,updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=? AND state='queued'")
        .bind(token).bind(task_id).execute(&state.db).await?;
    Ok(result.rows_affected() == 1)
}

async fn run_claimed(state: &AppState, task_id: &str, token: &str) {
    let started = std::time::Instant::now();
    const MAX_TASK_RETRIES: u32 = 2;
    let mut attempt = 0u32;
    let outcome = loop {
        match execute(state, task_id, token).await {
            Ok(outcome) => break Ok(outcome),
            Err(error)
                if error.retryable
                    && attempt < MAX_TASK_RETRIES
                    && !state.tasks.is_cancelled(token) =>
            {
                match sqlx::query_scalar::<_, i64>(
                    "SELECT count(*) FROM agent_reviews WHERE task_id=? AND state='pending'",
                )
                .bind(task_id)
                .fetch_one(&state.db)
                .await
                {
                    Ok(0) => (),
                    Ok(_) => break Err(error),
                    Err(e) => break Err(RuntimeError::new("db_error", e.to_string())),
                }
                attempt += 1;
                if let Err(e) = journal::append_event(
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
                .await
                {
                    break Err(RuntimeError::new("db_error", e.to_string()));
                }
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
    if let Err(e) = journal::append_event(
        &state.db,
        task_id,
        "engine",
        &json!({"elapsed_ms": started.elapsed().as_millis() as u64,"run_id":token}),
    )
    .await
    {
        warn!(task_id, "记录耗时失败：{e}");
    }
}

async fn execute(
    state: &AppState,
    task_id: &str,
    token: &str,
) -> Result<RuntimeOutcome, RuntimeError> {
    let row = sqlx::query(
        "SELECT runtime,model,goal,kind,input_json FROM agent_tasks WHERE id=? AND state='running' AND run_id=?",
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
        model: runtime::selected_model(&state.cfg.agent, &runtime_kind, task_model.as_deref()),
    };
    let runtime: Arc<dyn AgentRuntime> = match runtime_kind.as_str() {
        "opencode" => Arc::new(super::opencode::OpenCodeRuntime),
        "native" => Arc::new(super::native::NativeRuntime),
        _ => runtime::build(&state.cfg.agent),
    };
    journal::append_event(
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
    .await
    .map_err(|e| RuntimeError::new("db_error", e.to_string()))?;

    let cancel = state
        .tasks
        .flag(token)
        .ok_or_else(|| RuntimeError::new("cancelled", "运行已结束"))?;
    if state.tasks.is_cancelled(token) {
        return Err(RuntimeError::new("cancelled", "任务在启动前已被取消"));
    }
    let context = AgentContext {
        state,
        task_id,
        run_id: token,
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
    let summary: String = outcome.summary.chars().take(SUMMARY_LIMIT).collect();
    let (next, error) = match outcome.status.as_str() {
        "needs_review" => ("failed", Some("Agent 声明需要审核，但没有提交任何归档方案")),
        "completed" => (
            "failed",
            Some("Agent 未提交归档方案就声明完成；任务需要重新运行"),
        ),
        "rejected" => ("rejected", None),
        "cancelled" => ("cancelled", None),
        _ => ("failed", Some(summary.as_str())),
    };
    finish_run(state,task_id,token,next,error,"result",json!({"status": outcome.status,"summary":summary,"final_text":outcome.final_text,"usage":outcome.usage})).await
}

async fn persist_error(
    state: &AppState,
    task_id: &str,
    token: &str,
    error: RuntimeError,
) -> Result<(), sqlx::Error> {
    let message = format!("{}: {}", error.code, error.message);
    finish_run(
        state,
        task_id,
        token,
        "failed",
        Some(&message),
        "error",
        json!({"code":error.code,"message":error.message,"retryable":error.retryable}),
    )
    .await
}

/// 只有本轮仍持有 running 才能提交结果。已落库的方案即使在收尾时断线也交给人工核查。
#[allow(clippy::too_many_arguments)]
async fn finish_run(
    state: &AppState,
    task_id: &str,
    token: &str,
    next: &str,
    error: Option<&str>,
    kind: &str,
    payload: Value,
) -> Result<(), sqlx::Error> {
    let mut tx = state.db.begin_with("BEGIN IMMEDIATE").await?;
    let pending: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM agent_reviews WHERE task_id=? AND state='pending')",
    )
    .bind(task_id)
    .fetch_one(&mut *tx)
    .await?;
    let next = if pending { "waiting_review" } else { next };
    let error = if pending
        && matches!(
            payload["status"].as_str(),
            Some("completed" | "needs_review")
        ) {
        None
    } else {
        error
    };
    let updated=sqlx::query("UPDATE agent_tasks SET state=?,run_id=NULL,usage_json=COALESCE(?,usage_json),result_json=json_set(COALESCE(result_json,'{}'),'$.summary',?),error=?,finished_at=CASE WHEN ? THEN NULL ELSE strftime('%Y-%m-%dT%H:%M:%fZ','now') END,updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=? AND state='running' AND run_id=?")
        .bind(next).bind(payload.get("usage").map(Value::to_string)).bind(payload["summary"].as_str()).bind(error).bind(pending).bind(task_id).bind(token).execute(&mut *tx).await?;
    if updated.rows_affected() == 1 {
        journal::append_event(&mut *tx, task_id, kind, &payload).await?;
    }
    tx.commit().await
}

pub async fn pause(state: &AppState, task_id: &str) -> Result<(), String> {
    control(state, task_id, "pause").await
}
pub async fn resume(state: &AppState, task_id: &str) -> Result<(), String> {
    control(state, task_id, "resume").await
}
pub async fn cancel(state: &AppState, task_id: &str) -> Result<(), String> {
    control(state, task_id, "cancel").await
}
pub async fn rerun(state: &AppState, task_id: &str) -> Result<(), String> {
    control(state, task_id, "rerun").await
}

async fn control(state: &AppState, task_id: &str, action: &str) -> Result<(), String> {
    let db_err = |e: sqlx::Error| format!("任务控制失败：{e}");
    let mut tx = state
        .db
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(db_err)?;
    let row=sqlx::query("SELECT t.state,t.run_id,r.id AS review_id,r.state AS decision,r.plan_json FROM agent_tasks t LEFT JOIN agent_reviews r ON r.task_id=t.id WHERE t.id=?").bind(task_id).fetch_one(&mut *tx).await.map_err(db_err)?;
    let run: Option<String> = row.get("run_id");
    let decision: Option<&str> = row.get("decision");
    if decision == Some("approved") {
        return Err("任务已审核通过".into());
    }
    let next = match (action, row.get::<&str, _>("state")) {
        ("pause", "queued" | "running" | "waiting_review") => "paused",
        ("resume", "paused" | "failed") if decision == Some("pending") => "waiting_review",
        ("resume", "paused" | "failed") => "queued",
        ("cancel", "queued" | "paused" | "running" | "waiting_review" | "failed") => "cancelled",
        ("rerun", "paused" | "failed" | "cancelled" | "waiting_review" | "rejected") => "queued",
        _ => return Err("当前任务状态不允许此操作".into()),
    };
    if matches!(action, "rerun" | "cancel") && decision.is_some() {
        // 旧审核 ID 永不复用；撤回前保存完整记录，防止旧浏览器操作落到新方案。
        let snapshot=sqlx::query_scalar::<_,String>("SELECT json_object('id',id,'plan',json(plan_json),'decision',state,'corrections',json(corrections_json),'reviewer',reviewer,'instructions',instructions,'decided_at',decided_at) FROM agent_reviews WHERE task_id=?").bind(task_id).fetch_one(&mut *tx).await.map_err(db_err)?;
        journal::append_event(
            &mut *tx,
            task_id,
            "review_retired",
            &serde_json::from_str(&snapshot).map_err(|e| e.to_string())?,
        )
        .await
        .map_err(db_err)?;
        sqlx::query("DELETE FROM agent_reviews WHERE task_id=?")
            .bind(task_id)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
    }
    let reset = action == "rerun";
    sqlx::query("UPDATE agent_tasks SET state=?,run_id=NULL,step=CASE WHEN ? THEN 0 ELSE step END,error=NULL,result_json=CASE WHEN ? THEN NULL ELSE result_json END,usage_json=CASE WHEN ? THEN '{}' ELSE usage_json END,started_at=CASE WHEN ? THEN NULL ELSE started_at END,finished_at=CASE WHEN ? THEN strftime('%Y-%m-%dT%H:%M:%fZ','now') END,updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?")
        .bind(next).bind(reset).bind(reset).bind(reset).bind(reset).bind(next=="cancelled").bind(task_id).execute(&mut *tx).await.map_err(db_err)?;
    journal::append_event(&mut *tx, task_id, "control", &json!({"action":action}))
        .await
        .map_err(db_err)?;
    tx.commit().await.map_err(db_err)?;
    if let Some(token) = run {
        state.tasks.cancel(&token);
    }
    if next == "queued" {
        spawn(state.clone(), task_id.to_owned());
    }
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
    let mut tx = state.db.begin().await.map_err(|_| "创建指令事务失败")?;
    let updated = sqlx::query(
        "UPDATE agent_tasks SET instructions=CASE WHEN instructions='' THEN ? ELSE instructions || '\n' || ? END,updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=? AND state NOT IN ('succeeded','rejected','cancelled')",
    )
    .bind(instruction)
    .bind(instruction)
    .bind(task_id)
    .execute(&mut *tx)
    .await
    .map_err(|_| "追加指令失败".to_owned())?;
    if updated.rows_affected() == 0 {
        return Err("任务已结束，无法追加指令".into());
    }
    journal::append_event(
        &mut *tx,
        task_id,
        "instruction",
        &json!({"instruction": instruction}),
    )
    .await
    .map_err(|_| "指令审计失败")?;
    tx.commit().await.map_err(|_| "指令提交失败")?;
    // 暂停中的任务收到指令后不自动继续，由人工点击恢复。
    Ok(())
}
