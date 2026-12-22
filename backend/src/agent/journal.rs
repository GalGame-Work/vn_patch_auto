// SPDX-License-Identifier: MPL-2.0
// License terms: https://www.mozilla.org/MPL/2.0/

//! 任务审计日志。每个模型步骤、工具调用和策略决定都会持久化，
//! 前端据此还原 Agent 的完整行动轨迹。

use serde_json::{json, Value};
use sqlx::SqlitePool;
use uuid::Uuid;

fn audit_json(value: &Value) -> String {
    let mut sanitized = value.clone();
    crate::tools::redact_text(&mut sanitized);
    sanitized.to_string()
}

pub async fn append_event(
    db: impl sqlx::Executor<'_, Database = sqlx::Sqlite>,
    task_id: &str,
    kind: &str,
    payload: &Value,
) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "INSERT INTO agent_events(id,task_id,seq,kind,payload_json)
         SELECT ?,?,COALESCE(MAX(seq),0)+1,?,? FROM agent_events WHERE task_id=?
         RETURNING seq",
    )
    .bind(Uuid::new_v4().to_string())
    .bind(task_id)
    .bind(kind)
    .bind(audit_json(payload))
    .bind(task_id)
    .fetch_one(db)
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn record_tool_call(
    db: impl sqlx::Executor<'_, Database = sqlx::Sqlite>,
    task_id: &str,
    tool_name: &str,
    arguments: &Value,
    result: &Value,
    ok: bool,
    error_code: Option<&str>,
    duration_ms: u64,
    idempotency_key: Option<&str>,
) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "INSERT INTO agent_tool_calls(id,task_id,seq,tool_name,arguments_json,result_json,status,error_code,duration_ms,idempotency_key)
         SELECT ?,?,COALESCE(MAX(seq),0)+1,?,?,?,?,?,?,? FROM agent_tool_calls WHERE task_id=?
         RETURNING seq",
    )
    .bind(Uuid::new_v4().to_string())
    .bind(task_id)
    .bind(tool_name)
    .bind(audit_json(arguments))
    .bind(audit_json(result))
    .bind(if ok { "ok" } else { "error" })
    .bind(error_code)
    .bind(duration_ms as i64)
    .bind(idempotency_key)
    .bind(task_id)
    .fetch_one(db)
    .await
}

pub async fn model_step(
    db: &SqlitePool,
    task_id: &str,
    content: Option<&str>,
    tool_calls: &Value,
    usage: &Value,
) -> Result<(), sqlx::Error> {
    let payload = json!({
        "content": content,
        "tool_calls": tool_calls,
        "usage": usage,
    });
    append_event(db, task_id, "model", &payload).await?;
    Ok(())
}

pub async fn set_step(
    db: &SqlitePool,
    task_id: &str,
    run_id: &str,
    step: i64,
) -> Result<(), sqlx::Error> {
    let result=sqlx::query(
        "UPDATE agent_tasks SET step=?, updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=? AND state='running' AND run_id=?",
    )
    .bind(step)
    .bind(task_id)
    .bind(run_id)
    .execute(db)
    .await?;
    if result.rows_affected() == 0 {
        return Err(sqlx::Error::RowNotFound);
    }
    Ok(())
}
