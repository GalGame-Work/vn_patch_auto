// SPDX-License-Identifier: MPL-2.0
// License terms: https://www.mozilla.org/MPL/2.0/

//! 人工审核、纠正与 Telegram 发布提交边界。
//!
//! Agent 的 `plan.submit` 只产生待审核记录；本模块负责人工批准/驳回、
//! 结构化纠正、发布预览生成与显式发布。发布前再次校验项目与归档状态，
//! 并通过 `preview -> sending` 原子领取避免重复发送。

use crate::{models::ReviewDecisionInput, state::AppState};
use serde_json::{json, Value};
use sqlx::{Row, Sqlite, Transaction};
use std::time::Duration;
use tracing::warn;
use uuid::Uuid;

const TELEGRAM_LIMIT: usize = 4096;
const ALLOWED_TOP_KEYS: &[&str] = &[
    "work",
    "project",
    "version",
    "classification",
    "notes",
    "confidence",
];

pub async fn list(
    state: &AppState,
    status: Option<&str>,
    limit: i64,
) -> Result<Vec<Value>, String> {
    let limit = limit.clamp(1, 200);
    let rows =
        match status.filter(|value| !value.is_empty()) {
            Some(status) => sqlx::query(
                "SELECT r.id,r.task_id,r.state,r.reviewer,r.created_at,r.decided_at,r.plan_json,
                        t.kind,t.goal,t.state AS task_state,t.model
                 FROM agent_reviews r JOIN agent_tasks t ON t.id=r.task_id
                 WHERE r.state=? ORDER BY r.created_at DESC LIMIT ?",
            )
            .bind(status)
            .bind(limit)
            .fetch_all(&state.db)
            .await,
            None => sqlx::query(
                "SELECT r.id,r.task_id,r.state,r.reviewer,r.created_at,r.decided_at,r.plan_json,
                        t.kind,t.goal,t.state AS task_state,t.model
                 FROM agent_reviews r JOIN agent_tasks t ON t.id=r.task_id
                 ORDER BY r.state='pending' DESC, r.created_at DESC LIMIT ?",
            )
            .bind(limit)
            .fetch_all(&state.db)
            .await,
        }
        .map_err(|_| "查询审核队列失败".to_owned())?;
    Ok(rows
        .into_iter()
        .map(|row| {
            let plan: Value = serde_json::from_str(&row.get::<String, _>("plan_json"))
                .unwrap_or(Value::Null);
            let normalized = plan.get("normalized").cloned().unwrap_or(Value::Null);
            json!({
                "id": row.get::<String,_>("id"),
                "task_id": row.get::<String,_>("task_id"),
                "state": row.get::<String,_>("state"),
                "reviewer": row.get::<Option<String>,_>("reviewer"),
                "created_at": row.get::<String,_>("created_at"),
                "decided_at": row.get::<Option<String>,_>("decided_at"),
                "kind": row.get::<String,_>("kind"),
                "goal": row.get::<String,_>("goal"),
                "task_state": row.get::<String,_>("task_state"),
                "model": row.get::<Option<String>,_>("model"),
                "title": normalized.pointer("/project/canonical_name").and_then(Value::as_str),
                "url": normalized.pointer("/version/source_url").and_then(Value::as_str),
                "summary": normalized.pointer("/project/summary").and_then(Value::as_str),
                "confidence": normalized.get("confidence").cloned().unwrap_or(Value::Null),
                "project_id": plan.get("project_id").and_then(Value::as_str),
                "version_id": plan.get("version_id").and_then(Value::as_str),
                "archive_count": plan.get("archive_ids").and_then(Value::as_array).map(|ids| ids.len()),
            })
        })
        .collect())
}

pub async fn get(state: &AppState, review_id: &str) -> Result<Value, String> {
    let row = load_review(state, review_id).await?;
    Ok(review_json(&row))
}

fn review_json(row: &sqlx::sqlite::SqliteRow) -> Value {
    let plan_json: String = row.get("plan_json");
    let corrections_json: String = row.get("corrections_json");
    json!({
        "id": row.get::<String,_>("id"),
        "task_id": row.get::<String,_>("task_id"),
        "state": row.get::<String,_>("state"),
        "reviewer": row.get::<Option<String>,_>("reviewer"),
        "instructions": row.get::<Option<String>,_>("instructions"),
        "created_at": row.get::<String,_>("created_at"),
        "decided_at": row.get::<Option<String>,_>("decided_at"),
        "plan": serde_json::from_str::<Value>(&plan_json).unwrap_or(Value::Null),
        "corrections": serde_json::from_str::<Value>(&corrections_json).unwrap_or(Value::Null),
        "goal": row.get::<Option<String>,_>("goal"),
        "kind": row.get::<Option<String>,_>("kind"),
        "task_state": row.get::<Option<String>,_>("task_state"),
        "model": row.get::<Option<String>,_>("model"),
    })
}

async fn load_review(state: &AppState, review_id: &str) -> Result<sqlx::sqlite::SqliteRow, String> {
    sqlx::query(
        "SELECT r.id,r.task_id,r.state,r.plan_json,r.corrections_json,r.instructions,r.reviewer,
                r.created_at,r.decided_at,t.goal,t.kind,t.state AS task_state,t.model
         FROM agent_reviews r JOIN agent_tasks t ON t.id=r.task_id WHERE r.id=?",
    )
    .bind(review_id)
    .fetch_optional(&state.db)
    .await
    .map_err(|_| "读取审核单失败".to_owned())?
    .ok_or_else(|| "审核单不存在".to_owned())
}

pub async fn decide(
    state: &AppState,
    review_id: &str,
    approve: bool,
    input: ReviewDecisionInput,
) -> Result<Value, String> {
    let row = load_review(state, review_id).await?;
    let current_state: String = row.get("state");
    if current_state != "pending" {
        return Err("审核单已经处理过".into());
    }
    let task_id: String = row.get("task_id");
    let task_state: String = row.get("task_state");
    if !matches!(task_state.as_str(), "waiting_review" | "paused" | "running") {
        return Err("任务不在等待审核状态".into());
    }
    let plan_json: String = row.get("plan_json");
    let mut snapshot: Value =
        serde_json::from_str(&plan_json).map_err(|_| "审核单中的方案已损坏".to_owned())?;
    validate_corrections(&input.corrections)?;

    if approve {
        approve_inner(state, review_id, &task_id, &mut snapshot, input).await
    } else {
        reject_inner(state, review_id, &task_id, input).await
    }
}

async fn approve_inner(
    state: &AppState,
    review_id: &str,
    task_id: &str,
    snapshot: &mut Value,
    input: ReviewDecisionInput,
) -> Result<Value, String> {
    let work_id = snapshot_string(snapshot, "work_id")?;
    let project_id = snapshot_string(snapshot, "project_id")?;
    let version_id = snapshot_string(snapshot, "version_id")?;
    let archive_ids = snapshot
        .get("archive_ids")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let corrections = input.corrections.clone();
    let reviewer = input.reviewer.unwrap_or_else(|| "human".into());

    let mut tx = state
        .db
        .begin()
        .await
        .map_err(|_| "开始审核事务失败".to_owned())?;
    apply_corrections(&mut tx, &work_id, &project_id, &version_id, &corrections).await?;
    if let Some(normalized) = snapshot.get_mut("normalized") {
        merge_object(normalized, &corrections);
    }
    if !snapshot.get("policy").is_some_and(Value::is_object) {
        snapshot["policy"] = json!({});
    }
    snapshot["policy"]["human_approved"] = json!(true);
    snapshot["policy"]["reviewer"] = json!(reviewer);
    snapshot["policy"]["auto_publish_eligible"] = json!(false);

    sqlx::query(
        "UPDATE patch_projects SET status='approved',updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=? AND status IN ('pending_review','draft')",
    )
    .bind(&project_id)
    .execute(&mut *tx)
    .await
    .map_err(|_| "更新补丁项目状态失败".to_owned())?;
    if !archive_ids.is_empty() {
        for archive_id in &archive_ids {
            sqlx::query(
                "UPDATE archives SET state='approved',reviewed_by=?,reviewed_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=? AND state='pending_review'",
            )
            .bind(&reviewer)
            .bind(archive_id)
            .execute(&mut *tx)
            .await
            .map_err(|_| "更新归档状态失败".to_owned())?;
        }
    }
    sqlx::query(
        "UPDATE agent_reviews SET state='approved',corrections_json=?,instructions=?,reviewer=?,decided_at=strftime('%Y-%m-%dT%H:%M:%fZ','now'),plan_json=? WHERE id=?",
    )
    .bind(corrections.to_string())
    .bind(&input.instructions)
    .bind(&reviewer)
    .bind(snapshot.to_string())
    .bind(review_id)
    .execute(&mut *tx)
    .await
    .map_err(|_| "更新审核单失败".to_owned())?;
    sqlx::query(
        "UPDATE agent_tasks SET state='succeeded',finished_at=strftime('%Y-%m-%dT%H:%M:%fZ','now'),updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?",
    )
    .bind(task_id)
    .execute(&mut *tx)
    .await
    .map_err(|_| "更新任务状态失败".to_owned())?;
    tx.commit()
        .await
        .map_err(|_| "提交审核事务失败".to_owned())?;

    let publication =
        ensure_publication(state, &version_id, archive_ids.first().map(String::as_str)).await?;
    let _ = crate::agent::journal::append_event(
        &state.db,
        task_id,
        "review",
        &json!({
            "action": "approve",
            "review_id": review_id,
            "reviewer": reviewer,
            "publication_id": publication.get("id"),
        }),
    )
    .await;
    Ok(json!({
        "approved": true,
        "review_id": review_id,
        "project_id": project_id,
        "version_id": version_id,
        "publication": publication,
    }))
}

async fn reject_inner(
    state: &AppState,
    review_id: &str,
    task_id: &str,
    input: ReviewDecisionInput,
) -> Result<Value, String> {
    let row = sqlx::query("SELECT plan_json FROM agent_reviews WHERE id=?")
        .bind(review_id)
        .fetch_one(&state.db)
        .await
        .map_err(|_| "读取审核单失败".to_owned())?;
    let snapshot: Value =
        serde_json::from_str(&row.get::<String, _>("plan_json")).unwrap_or(Value::Null);
    let project_id = snapshot.get("project_id").and_then(Value::as_str);
    let version_id = snapshot.get("version_id").and_then(Value::as_str);
    let reviewer = input.reviewer.unwrap_or_else(|| "human".into());

    let mut tx = state
        .db
        .begin()
        .await
        .map_err(|_| "开始审核事务失败".to_owned())?;
    sqlx::query(
        "UPDATE agent_reviews SET state='rejected',corrections_json=?,instructions=?,reviewer=?,decided_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?",
    )
    .bind(input.corrections.to_string())
    .bind(&input.instructions)
    .bind(&reviewer)
    .bind(review_id)
    .execute(&mut *tx)
    .await
    .map_err(|_| "更新审核单失败".to_owned())?;
    if let Some(project_id) = project_id {
        sqlx::query("UPDATE patch_projects SET status='rejected',updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?")
            .bind(project_id)
            .execute(&mut *tx)
            .await
            .map_err(|_| "更新补丁项目失败".to_owned())?;
    }
    if let Some(version_id) = version_id {
        sqlx::query("UPDATE archives SET state='rejected' WHERE patch_version_id=? AND state IN ('pending_review','approved')")
            .bind(version_id)
            .execute(&mut *tx)
            .await
            .map_err(|_| "更新归档状态失败".to_owned())?;
    }
    sqlx::query(
        "UPDATE agent_tasks SET state='rejected',finished_at=strftime('%Y-%m-%dT%H:%M:%fZ','now'),updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?",
    )
    .bind(task_id)
    .execute(&mut *tx)
    .await
    .map_err(|_| "更新任务状态失败".to_owned())?;
    tx.commit()
        .await
        .map_err(|_| "提交审核事务失败".to_owned())?;
    let _ = crate::agent::journal::append_event(
        &state.db,
        task_id,
        "review",
        &json!({"action":"reject","review_id":review_id,"reviewer":reviewer}),
    )
    .await;
    Ok(json!({"approved": false, "rejected": true, "review_id": review_id}))
}

fn validate_corrections(corrections: &Value) -> Result<(), String> {
    if corrections.is_null() {
        return Ok(());
    }
    let Some(object) = corrections.as_object() else {
        return Err("corrections 必须是 JSON 对象".into());
    };
    for key in object.keys() {
        if !ALLOWED_TOP_KEYS.contains(&key.as_str()) {
            return Err(format!("不支持的纠正字段：{key}"));
        }
    }
    for key in ["work", "project", "version", "classification"] {
        if let Some(section) = object.get(key) {
            if !section.is_object() {
                return Err(format!("{key} 纠正必须是 JSON 对象"));
            }
        }
    }
    if let Some(classification) = object.get("classification").and_then(Value::as_object) {
        for flag in [
            "is_patch",
            "excludes_game_body",
            "excludes_trial",
            "excludes_ai_only",
        ] {
            if classification.get(flag).and_then(Value::as_bool) == Some(false) {
                return Err("人工纠正不能把收录范围声明改为 false；不收录请直接驳回".into());
            }
        }
    }
    if let Some(project) = object.get("project").and_then(Value::as_object) {
        if let Some(name) = project.get("canonical_name").and_then(Value::as_str) {
            let name = name.trim();
            if name.is_empty() || name.chars().count() > 200 {
                return Err("补丁项目名无效".into());
            }
        }
        if let Some(patch_type) = project.get("patch_type").and_then(Value::as_str) {
            if !["full_text", "interface", "partial", "integrated", "other"].contains(&patch_type) {
                return Err("patch_type 不在允许范围内".into());
            }
        }
    }
    if let Some(version) = object.get("version").and_then(Value::as_object) {
        if version.get("content_hash").is_some() || version.get("source_url").is_some() {
            return Err("人工纠正不能修改来源链接或内容哈希；请驳回并重跑任务".into());
        }
    }
    Ok(())
}

async fn apply_corrections(
    tx: &mut Transaction<'_, Sqlite>,
    work_id: &str,
    project_id: &str,
    version_id: &str,
    corrections: &Value,
) -> Result<(), String> {
    if let Some(work) = corrections.get("work").and_then(Value::as_object) {
        let text = |key: &str| {
            work.get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        };
        sqlx::query(
            "UPDATE works SET original_title=COALESCE(?,original_title),chinese_title=COALESCE(?,chinese_title),
             english_title=COALESCE(?,english_title),developer=COALESCE(?,developer),
             release_date=COALESCE(?,release_date),cover_url=COALESCE(?,cover_url),
             updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?",
        )
        .bind(text("original_title"))
        .bind(text("chinese_title"))
        .bind(text("english_title"))
        .bind(text("developer"))
        .bind(text("release_date"))
        .bind(text("cover_url"))
        .bind(work_id)
        .execute(&mut **tx)
        .await
        .map_err(|_| "应用作品纠正失败".to_owned())?;
    }
    if let Some(project) = corrections.get("project").and_then(Value::as_object) {
        let text = |key: &str| {
            project
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        };
        sqlx::query(
            "UPDATE patch_projects SET canonical_name=COALESCE(?,canonical_name),group_name=COALESCE(?,group_name),
             patch_type=COALESCE(?,patch_type),summary=COALESCE(?,summary),
             updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?",
        )
        .bind(text("canonical_name"))
        .bind(text("group_name"))
        .bind(text("patch_type"))
        .bind(text("summary"))
        .bind(project_id)
        .execute(&mut **tx)
        .await
        .map_err(|_| "应用补丁项目纠正失败".to_owned())?;
    }
    if let Some(version) = corrections.get("version").and_then(Value::as_object) {
        let text = |key: &str| {
            version
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        };
        sqlx::query(
            "UPDATE patch_versions SET version=COALESCE(?,version),applies_to=COALESCE(?,applies_to) WHERE id=?",
        )
        .bind(text("version"))
        .bind(text("applies_to"))
        .bind(version_id)
        .execute(&mut **tx)
        .await
        .map_err(|_| "应用版本纠正失败".to_owned())?;
    }
    Ok(())
}

fn merge_object(target: &mut Value, patch: &Value) {
    let Some(source) = patch.as_object() else {
        return;
    };
    if !target.is_object() {
        *target = json!({});
    }
    if let Some(map) = target.as_object_mut() {
        for (key, value) in source {
            if matches!(
                key.as_str(),
                "work" | "project" | "version" | "classification"
            ) {
                if value.is_object() {
                    let entry = map.entry(key.clone()).or_insert_with(|| json!({}));
                    if entry.is_object() {
                        if let (Some(entry_map), Some(value_map)) =
                            (entry.as_object_mut(), value.as_object())
                        {
                            for (inner_key, inner_value) in value_map {
                                entry_map.insert(inner_key.clone(), inner_value.clone());
                            }
                        }
                    }
                }
            } else {
                map.insert(key.clone(), value.clone());
            }
        }
    }
}

fn snapshot_string(snapshot: &Value, key: &str) -> Result<String, String> {
    snapshot
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| format!("审核方案缺少 {key}"))
}

/// 为已批准的版本生成发布预览；同一版本已有预览或已发布时不重复创建。
pub async fn ensure_publication(
    state: &AppState,
    version_id: &str,
    archive_id: Option<&str>,
) -> Result<Value, String> {
    if let Some(row) = sqlx::query(
        "SELECT id,preview_text,state FROM telegram_publications WHERE patch_version_id=? AND state IN ('preview','sending','published') ORDER BY created_at DESC LIMIT 1",
    )
    .bind(version_id)
    .fetch_optional(&state.db)
    .await
    .map_err(|_| "查询发布预览失败".to_owned())?
    {
        return Ok(json!({
            "id": row.get::<String,_>("id"),
            "text": row.get::<String,_>("preview_text"),
            "state": row.get::<String,_>("state"),
            "existing": true,
        }));
    }

    let row = sqlx::query(
        "SELECT v.id,v.version,v.applies_to,v.source_url,p.canonical_name,p.group_name,p.patch_type,p.summary,
                COALESCE(w.chinese_title,w.original_title,w.english_title,p.canonical_name) AS work_title
         FROM patch_versions v JOIN patch_projects p ON p.id=v.project_id
         LEFT JOIN works w ON w.id=p.work_id WHERE v.id=?",
    )
    .bind(version_id)
    .fetch_optional(&state.db)
    .await
    .map_err(|_| "读取补丁版本失败".to_owned())?
    .ok_or_else(|| "补丁版本不存在".to_owned())?;
    let text = compose_preview(
        &row.get::<String, _>("work_title"),
        row.get::<Option<String>, _>("group_name").as_deref(),
        row.get::<Option<String>, _>("version").as_deref(),
        row.get::<Option<String>, _>("applies_to").as_deref(),
        row.get::<Option<String>, _>("patch_type").as_deref(),
        row.get::<Option<String>, _>("summary").as_deref(),
        &row.get::<String, _>("source_url"),
    );
    let chat_id = state
        .cfg
        .telegram_chat_id
        .clone()
        .unwrap_or_else(|| "unconfigured".into());
    let id = Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO telegram_publications(id,patch_version_id,archive_id,chat_id,preview_text,state)
         VALUES (?,?,?,?,?,'preview')",
    )
    .bind(&id)
    .bind(version_id)
    .bind(archive_id)
    .bind(&chat_id)
    .bind(&text)
    .execute(&state.db)
    .await
    .map_err(|_| "创建发布预览失败".to_owned())?;
    Ok(json!({"id": id, "text": text, "state": "preview", "existing": false}))
}

pub fn compose_preview(
    work_title: &str,
    group_name: Option<&str>,
    version: Option<&str>,
    applies_to: Option<&str>,
    patch_type: Option<&str>,
    summary: Option<&str>,
    source_url: &str,
) -> String {
    let mut body = format!("<b>{}</b>", html_escape(work_title));
    if let Some(version) = version {
        body.push_str(&format!("\n版本：{}", html_escape(version)));
    }
    if let Some(applies_to) = applies_to {
        body.push_str(&format!("\n适用版本：{}", html_escape(applies_to)));
    }
    if let Some(group) = group_name {
        body.push_str(&format!("\n汉化组：{}", html_escape(group)));
    }
    if let Some(patch_type) = patch_type {
        body.push_str(&format!("\n类型：{}", html_escape(patch_type)));
    }
    if let Some(summary) = summary {
        body.push_str(&format!("\n\n{}", html_escape(summary)));
    }
    let suffix = format!(
        "\n\n<a href=\"{}\">原始发布地址</a>",
        html_escape(source_url)
    );
    limit_text(&body, &suffix, TELEGRAM_LIMIT)
}

pub async fn list_publications(state: &AppState, limit: i64) -> Result<Vec<Value>, String> {
    let rows = sqlx::query(
        "SELECT tp.id,tp.patch_version_id,tp.archive_id,tp.chat_id,tp.message_id,tp.preview_text,
                tp.state,tp.created_at,tp.published_at,p.canonical_name,
                COALESCE(w.chinese_title,w.original_title,w.english_title,p.canonical_name) AS work_title
         FROM telegram_publications tp
         JOIN patch_versions v ON v.id=tp.patch_version_id
         JOIN patch_projects p ON p.id=v.project_id
         LEFT JOIN works w ON w.id=p.work_id
         ORDER BY tp.created_at DESC LIMIT ?",
    )
    .bind(limit.clamp(1, 200))
    .fetch_all(&state.db)
    .await
    .map_err(|_| "查询发布记录失败".to_owned())?;
    Ok(rows
        .into_iter()
        .map(|row| {
            json!({
                "id": row.get::<String,_>("id"),
                "patch_version_id": row.get::<String,_>("patch_version_id"),
                "archive_id": row.get::<Option<String>,_>("archive_id"),
                "chat_id": row.get::<String,_>("chat_id"),
                "message_id": row.get::<Option<i64>,_>("message_id"),
                "text": row.get::<String,_>("preview_text"),
                "state": row.get::<String,_>("state"),
                "created_at": row.get::<String,_>("created_at"),
                "published_at": row.get::<Option<String>,_>("published_at"),
                "project_name": row.get::<String,_>("canonical_name"),
                "work_title": row.get::<String,_>("work_title"),
            })
        })
        .collect())
}

/// 显式发布边界：只有已批准的项目和归档可以发送；`preview -> sending` 原子领取。
pub async fn publish(state: &AppState, publication_id: &str) -> Result<Value, String> {
    if !state.cfg.telegram_enabled() {
        return Err("请先配置 TELEGRAM_BOT_TOKEN 与 TELEGRAM_CHAT_ID".into());
    }
    let row = sqlx::query(
        "SELECT tp.id,tp.patch_version_id,tp.archive_id,tp.chat_id,tp.preview_text,tp.state,
                v.project_id,p.status AS project_status
         FROM telegram_publications tp
         JOIN patch_versions v ON v.id=tp.patch_version_id
         JOIN patch_projects p ON p.id=v.project_id WHERE tp.id=?",
    )
    .bind(publication_id)
    .fetch_optional(&state.db)
    .await
    .map_err(|_| "读取发布记录失败".to_owned())?
    .ok_or_else(|| "发布记录不存在".to_owned())?;
    let state_name: String = row.get("state");
    if state_name == "published" {
        return Err("该版本已经发布过；为避免重复发布，已拒绝再次发送".into());
    }
    if state_name != "preview" {
        return Err("发布记录不在可发送状态".into());
    }
    if row.get::<String, _>("project_status") != "approved" {
        return Err("补丁项目尚未审核通过，不能发布".into());
    }
    if let Some(archive_id) = row.get::<Option<String>, _>("archive_id") {
        let archive_state: Option<String> =
            sqlx::query_scalar("SELECT state FROM archives WHERE id=?")
                .bind(archive_id)
                .fetch_optional(&state.db)
                .await
                .map_err(|_| "读取归档状态失败".to_owned())?;
        if archive_state.as_deref() != Some("approved") {
            return Err("归档文件尚未审核通过，不能发布".into());
        }
    }

    let claimed = sqlx::query(
        "UPDATE telegram_publications SET state='sending' WHERE id=? AND state='preview'",
    )
    .bind(publication_id)
    .execute(&state.db)
    .await
    .map_err(|_| "领取发布任务失败".to_owned())?;
    if claimed.rows_affected() == 0 {
        return Err("发布任务已被其他请求领取".into());
    }

    let token = state.cfg.telegram_bot_token.as_deref().unwrap_or_default();
    let chat_id: String = row.get("chat_id");
    let text: String = row.get("preview_text");
    let endpoint = format!("https://api.telegram.org/bot{token}/sendMessage");
    let response = state
        .http
        .post(endpoint)
        .json(&json!({
            "chat_id": chat_id,
            "text": text,
            "parse_mode": "HTML",
            "disable_web_page_preview": true,
        }))
        .timeout(Duration::from_secs(30))
        .send()
        .await;
    let payload: Value = match response {
        Ok(response) => response.json().await.unwrap_or(Value::Null),
        Err(_) => Value::Null,
    };
    if payload.get("ok").and_then(Value::as_bool) != Some(true) {
        let error_code = payload
            .get("error_code")
            .and_then(Value::as_i64)
            .map(|code| format!("telegram_{code}"))
            .unwrap_or_else(|| "telegram_request_failed".into());
        let safe = json!({"ok": false, "error_code": error_code});
        let _ = sqlx::query(
            "UPDATE telegram_publications SET state='failed',response_json=? WHERE id=?",
        )
        .bind(safe.to_string())
        .bind(publication_id)
        .execute(&state.db)
        .await;
        return Err("Telegram 拒绝了这次发布请求；请检查 Bot 权限、频道 ID 与消息内容".into());
    }
    let message_id = payload
        .pointer("/result/message_id")
        .and_then(Value::as_i64)
        .ok_or_else(|| "Telegram 响应缺少消息编号".to_owned())?;
    let result = payload.get("result").cloned().unwrap_or(Value::Null);
    let version_id: String = row.get("patch_version_id");
    let project_id: String = row.get("project_id");
    let safe_response = json!({
        "ok": true,
        "message_id": message_id,
        "date": result.get("date").cloned().unwrap_or(Value::Null),
        "chat": result.get("chat").and_then(|chat| chat.get("id")).cloned().unwrap_or(Value::Null),
    });

    let mut tx = state
        .db
        .begin()
        .await
        .map_err(|_| "开始发布事务失败".to_owned())?;
    sqlx::query(
        "UPDATE telegram_publications SET state='published',message_id=?,response_json=?,published_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?",
    )
    .bind(message_id)
    .bind(safe_response.to_string())
    .bind(publication_id)
    .execute(&mut *tx)
    .await
    .map_err(|_| "更新发布记录失败".to_owned())?;
    sqlx::query(
        "UPDATE patch_projects SET status='archived',updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=? AND status='approved'",
    )
    .bind(&project_id)
    .execute(&mut *tx)
    .await
    .map_err(|_| "更新补丁项目状态失败".to_owned())?;
    sqlx::query(
        "UPDATE archives SET state='archived' WHERE patch_version_id=? AND state='approved'",
    )
    .bind(&version_id)
    .execute(&mut *tx)
    .await
    .map_err(|_| "更新归档状态失败".to_owned())?;
    tx.commit()
        .await
        .map_err(|_| "提交发布事务失败".to_owned())?;

    let task_id: Option<String> = sqlx::query_scalar(
        "SELECT task_id FROM agent_reviews WHERE json_extract(plan_json,'$.version_id')=? ORDER BY created_at DESC LIMIT 1",
    )
    .bind(&version_id)
    .fetch_optional(&state.db)
    .await
    .ok()
    .flatten();
    if let Some(task_id) = task_id {
        let _ = crate::agent::journal::append_event(
            &state.db,
            &task_id,
            "publication",
            &json!({"publication_id": publication_id, "message_id": message_id}),
        )
        .await;
    }
    Ok(json!({
        "published": true,
        "publication_id": publication_id,
        "message_id": message_id,
        "project_id": project_id,
        "version_id": version_id,
    }))
}

/// 旧前端按补丁 ID 发布的兼容入口：先解析为版本与预览，再走显式发布边界。
pub async fn publish_legacy(state: &AppState, id: &str) -> Result<Value, String> {
    if sqlx::query("SELECT 1 FROM telegram_publications WHERE id=?")
        .bind(id)
        .fetch_optional(&state.db)
        .await
        .map_err(|_| "查询发布记录失败".to_owned())?
        .is_some()
    {
        return publish(state, id).await;
    }
    let version_id: Option<String> = sqlx::query_scalar(
        "SELECT id FROM patch_versions WHERE id=? OR project_id=? ORDER BY created_at DESC LIMIT 1",
    )
    .bind(id)
    .bind(id)
    .fetch_optional(&state.db)
    .await
    .map_err(|_| "解析补丁版本失败".to_owned())?;
    let Some(version_id) = version_id else {
        return Err("补丁不存在".into());
    };
    let archive_id: Option<String> = sqlx::query_scalar(
        "SELECT id FROM archives WHERE patch_version_id=? AND state IN ('approved','archived') ORDER BY created_at DESC LIMIT 1",
    )
    .bind(&version_id)
    .fetch_optional(&state.db)
    .await
    .map_err(|_| "查询归档失败".to_owned())?;
    let publication = ensure_publication(state, &version_id, archive_id.as_deref()).await?;
    let publication_id = publication
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| "创建发布预览失败".to_owned())?;
    publish(state, publication_id).await
}

/// 仅当用户显式开启自动策略、来源全部可信、且方案通过确定性校验时才自动批准。
pub async fn maybe_auto_publish(state: &AppState, task_id: &str) {
    if !state.cfg.agent.auto_publish || state.cfg.publish_mode != "automatic" {
        return;
    }
    let review = sqlx::query(
        "SELECT r.id,r.plan_json FROM agent_reviews r JOIN agent_tasks t ON t.id=r.task_id
         WHERE r.task_id=? AND r.state='pending' LIMIT 1",
    )
    .bind(task_id)
    .fetch_optional(&state.db)
    .await;
    let Ok(Some(review)) = review else {
        return;
    };
    let review_id: String = review.get("id");
    let snapshot: Value =
        serde_json::from_str(&review.get::<String, _>("plan_json")).unwrap_or(Value::Null);
    let confidence = snapshot
        .pointer("/normalized/confidence")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    if confidence < 0.9 {
        return;
    }
    let evidence_ids = snapshot
        .get("evidence_ids")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if evidence_ids.is_empty() {
        return;
    }
    let trusted = state.cfg.trusted_source_kinds.clone();
    for evidence_id in evidence_ids.iter().filter_map(Value::as_str) {
        let kind: Option<String> = sqlx::query_scalar(
            "SELECT s.kind FROM evidence e JOIN sources s ON s.id=e.source_id WHERE e.id=?",
        )
        .bind(evidence_id)
        .fetch_optional(&state.db)
        .await
        .ok()
        .flatten();
        match kind {
            Some(kind) if trusted.contains(&kind) => {}
            _ => return,
        }
    }
    let decision = ReviewDecisionInput {
        corrections: Value::Null,
        instructions: None,
        reviewer: Some("auto-policy".into()),
    };
    match decide(state, &review_id, true, decision).await {
        Ok(result) => {
            if let Some(publication_id) = result.pointer("/publication/id").and_then(Value::as_str)
            {
                if let Err(error) = publish(state, publication_id).await {
                    warn!(task_id, "自动发布未完成，保留预览：{error}");
                }
            }
        }
        Err(error) => warn!(task_id, "自动审核失败：{error}"),
    }
}

fn html_escape(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn limit_text(body: &str, suffix: &str, limit: usize) -> String {
    let suffix_len = suffix.chars().count();
    if suffix_len >= limit {
        return body.chars().take(limit).collect();
    }
    if body.chars().count() + suffix_len <= limit {
        return format!("{body}{suffix}");
    }
    let budget = limit - suffix_len;
    let mut head: String = body.chars().take(budget).collect();
    if let Some(index) = head.rfind(char::is_whitespace) {
        if !head[..index].trim().is_empty() {
            head.truncate(index);
        }
    }
    if let Some(index) = head.rfind('<') {
        if !head[index..].contains('>') {
            head.truncate(index);
        }
    }
    if let Some(index) = head.rfind('&') {
        if !head[index..].contains(';') {
            head.truncate(index);
        }
    }
    head.push_str(suffix);
    head
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_escapes_html_and_respects_limit() {
        let text = compose_preview(
            "<作品>",
            None,
            Some("1.0"),
            None,
            Some("full_text"),
            Some("<不能注入>"),
            "https://example.org/p",
        );
        assert!(text.contains("&lt;作品&gt;"));
        assert!(text.contains("&lt;不能注入&gt;"));
        assert!(text.chars().count() <= TELEGRAM_LIMIT);
    }

    #[test]
    fn corrections_reject_unsupported_fields() {
        assert!(validate_corrections(&json!({"sql":"DROP TABLE"})).is_err());
        assert!(validate_corrections(&json!({"project":{"canonical_name":"新名称"}})).is_ok());
        assert!(validate_corrections(&json!({"version":{"content_hash":"x"}})).is_err());
    }
}
