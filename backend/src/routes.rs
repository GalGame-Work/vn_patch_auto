// SPDX-License-Identifier: MPL-2.0
// License terms: https://www.mozilla.org/MPL/2.0/

//! HTTP API：公开检索、社区投稿、MCP 工具端点与 Agent 管理工作台。

use crate::{
    agent::{engine, review},
    history, mcp,
    models::{
        ApiError, CreateTaskInput, GameView, InstructionInput, PatchView, ReviewDecisionInput,
        SourceInput, SourceView, SubmissionInput, TaskSummary,
    },
    pipeline,
    state::AppState,
    tools,
};
use axum::{
    body::Body,
    extract::{ConnectInfo, DefaultBodyLimit, Path, Query, State},
    http::{header, HeaderValue, Request, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::Row;
use std::net::IpAddr;

const X_FORWARDED_FOR: &str = "x-forwarded-for";

pub fn router(state: AppState) -> Router {
    let admin = Router::new()
        .merge(crate::quarantine::routes())
        .route("/stats", get(stats))
        .route("/sources", get(sources).post(add_source))
        .route("/evidence", get(evidence))
        .route("/tasks", get(tasks).post(create_task))
        .route("/tasks/{id}", get(task_detail))
        .route("/tasks/{id}/pause", post(pause_task))
        .route("/tasks/{id}/resume", post(resume_task))
        .route("/tasks/{id}/cancel", post(cancel_task))
        .route("/tasks/{id}/rerun", post(rerun_task))
        .route("/tasks/{id}/instructions", post(add_instruction))
        .route("/reviews", get(reviews))
        .route("/reviews/{id}", get(review_detail))
        .route("/reviews/{id}/approve", post(approve_review))
        .route("/reviews/{id}/reject", post(reject_review))
        .route("/publications", get(publications))
        .route("/publications/{id}/publish", post(publish_publication))
        .route("/skills", get(skills))
        .route("/tools", get(tool_specs))
        .route("/agent/config", get(agent_config))
        .route("/import/telegram", post(import_telegram))
        .route("/history/import", post(crate::archive_index::import))
        .route("/history/batches", get(crate::archive_index::batches))
        .route("/history/entries", get(crate::archive_index::entries))
        .route(
            "/history/telegram",
            get(history::links::list).post(history::links::decide),
        )
        // 兼容旧前端路由。
        .route("/review", get(reviews_legacy))
        .route("/review/{id}/approve", post(approve_review))
        .route("/review/{id}/reject", post(reject_review))
        .route("/publish/{id}", post(publish_legacy))
        .route("/jobs", get(jobs_legacy))
        .layer(DefaultBodyLimit::max(50 * 1024 * 1024))
        .route_layer(middleware::from_fn_with_state(state.clone(), require_admin));

    Router::new()
        .route("/api/health", get(health))
        .route("/api/catalog/stats", get(catalog_stats))
        .route("/api/games", get(games))
        .route("/api/patches", get(patches))
        .route("/api/submissions", post(submit_link))
        .route("/api/mcp/{task_id}", post(mcp::handle_task))
        .nest("/api", admin)
        .with_state(state)
}

async fn require_admin(
    State(state): State<AppState>,
    request: Request<Body>,
    next: Next,
) -> Response {
    let Some(expected) = state.cfg.admin_token.as_deref() else {
        return api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "管理 API 尚未启用：请设置 ADMIN_TOKEN",
        );
    };
    if expected.len() < 32 {
        return api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "ADMIN_TOKEN 至少需要 32 个字符",
        );
    }
    let supplied = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .unwrap_or("");
    if constant_time_eq(expected.as_bytes(), supplied.as_bytes()) {
        next.run(request).await
    } else {
        api_error(StatusCode::UNAUTHORIZED, "需要有效的管理员令牌")
    }
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    left.iter()
        .zip(right)
        .fold(0u8, |diff, (a, b)| diff | (a ^ b))
        == 0
}

fn api_error(status: StatusCode, message: &str) -> Response {
    (
        status,
        Json(ApiError {
            error: message.to_owned(),
        }),
    )
        .into_response()
}

async fn health() -> Json<Value> {
    Json(json!({"status": "ok", "service": "vn_patch_auto", "architecture": "agent_first"}))
}

// ---------------------------------------------------------------------------
// 公开检索
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct SearchQuery {
    q: Option<String>,
}

fn fts_prefix_query(input: &str) -> String {
    input
        .split_whitespace()
        .map(|term| format!("\"{}\"*", term.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(" AND ")
}

async fn catalog_stats(State(state): State<AppState>) -> Result<Json<Value>, Response> {
    let row=sqlx::query("SELECT count(DISTINCT p.work_id) games,count(*) patches FROM patch_projects p WHERE p.status IN ('approved','archived') AND EXISTS(SELECT 1 FROM patch_versions v WHERE v.project_id=p.id AND v.visible=1)").fetch_one(&state.db).await.map_err(|_|api_error(StatusCode::INTERNAL_SERVER_ERROR,"读取公开统计失败"))?;
    Ok(Json(
        json!({"games":row.get::<i64,_>("games"),"patches":row.get::<i64,_>("patches")}),
    ))
}

async fn games(
    State(state): State<AppState>,
    Query(query): Query<SearchQuery>,
) -> Result<Json<Vec<GameView>>, Response> {
    let columns = "w.id, w.original_title, w.chinese_title, w.english_title, w.cover_url, w.developer, w.release_date, w.vndb_id, w.aliases_json, count(p.id) AS patch_count";
    let join = "FROM works w JOIN patch_projects p ON p.work_id=w.id AND p.status IN ('approved','archived') AND EXISTS(SELECT 1 FROM patch_versions v WHERE v.project_id=p.id AND v.visible=1)";
    let rows = if let Some(q) = query.q.as_deref().filter(|v| !v.trim().is_empty()) {
        if q.len() > 200 {
            return Err(api_error(StatusCode::BAD_REQUEST, "搜索词不能超过 200 个字节"));
        }
        let pattern = format!("%{}%", q.trim());
        let fts = fts_prefix_query(q);
        let sql = format!("SELECT {columns} {join} WHERE w.rowid IN (SELECT rowid FROM works_fts WHERE works_fts MATCH ?) OR w.original_title LIKE ? COLLATE NOCASE OR w.chinese_title LIKE ? COLLATE NOCASE OR w.english_title LIKE ? COLLATE NOCASE OR w.developer LIKE ? COLLATE NOCASE OR w.aliases_json LIKE ? COLLATE NOCASE GROUP BY w.id ORDER BY w.updated_at DESC LIMIT 100");
        match sqlx::query(&sql)
            .bind(&fts)
            .bind(&pattern)
            .bind(&pattern)
            .bind(&pattern)
            .bind(&pattern)
            .bind(&pattern)
            .fetch_all(&state.db)
            .await
        {
            Ok(rows) => Ok(rows),
            Err(_) => {
                let fallback = format!("SELECT {columns} {join} WHERE w.original_title LIKE ? COLLATE NOCASE OR w.chinese_title LIKE ? COLLATE NOCASE OR w.english_title LIKE ? COLLATE NOCASE OR w.developer LIKE ? COLLATE NOCASE OR w.aliases_json LIKE ? COLLATE NOCASE GROUP BY w.id ORDER BY w.updated_at DESC LIMIT 100");
                sqlx::query(&fallback)
                    .bind(&pattern)
                    .bind(&pattern)
                    .bind(&pattern)
                    .bind(&pattern)
                    .bind(&pattern)
                    .fetch_all(&state.db)
                    .await
            }
        }
    } else {
        sqlx::query(&format!(
            "SELECT {columns} {join} GROUP BY w.id ORDER BY w.updated_at DESC LIMIT 100"
        ))
        .fetch_all(&state.db)
        .await
    }
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "查询作品失败"))?;
    Ok(Json(
        rows.into_iter()
            .map(|row| GameView {
                id: row.get("id"),
                original_title: row.get("original_title"),
                chinese_title: row.get("chinese_title"),
                english_title: row.get("english_title"),
                cover_url: row.get("cover_url"),
                developer: row.get("developer"),
                release_date: row.get("release_date"),
                vndb_id: row.get("vndb_id"),
                aliases: serde_json::from_str(row.get::<&str, _>("aliases_json"))
                    .unwrap_or_default(),
                patch_count: row.get("patch_count"),
            })
            .collect(),
    ))
}

async fn patches(
    State(state): State<AppState>,
    Query(query): Query<SearchQuery>,
) -> Result<Json<Vec<PatchView>>, Response> {
    let base = "SELECT p.id,p.work_id,p.canonical_name,p.group_name,p.patch_type,p.summary,p.status,p.created_at,
                COALESCE(w.chinese_title,w.original_title,w.english_title,p.canonical_name) AS game_title,
                (SELECT v.version FROM patch_versions v WHERE v.project_id=p.id AND v.visible=1 ORDER BY v.created_at DESC,v.rowid DESC LIMIT 1) AS version,
                (SELECT v.applies_to FROM patch_versions v WHERE v.project_id=p.id AND v.visible=1 ORDER BY v.created_at DESC,v.rowid DESC LIMIT 1) AS applies_to,
                (SELECT v.source_url FROM patch_versions v WHERE v.project_id=p.id AND v.visible=1 ORDER BY v.created_at DESC,v.rowid DESC LIMIT 1) AS source_url,
                (SELECT max(tp.published_at) FROM telegram_publications tp JOIN patch_versions v ON v.id=tp.patch_version_id WHERE v.project_id=p.id AND v.visible=1 AND tp.state='published') AS published_at
                FROM patch_projects p LEFT JOIN works w ON w.id=p.work_id
                WHERE p.status IN ('approved','archived') AND EXISTS(SELECT 1 FROM patch_versions v WHERE v.project_id=p.id AND v.visible=1)";
    let rows = if let Some(q) = query.q.as_deref().filter(|v| !v.trim().is_empty()) {
        let pattern = format!("%{}%", q.trim());
        sqlx::query(&format!(
            "{base} AND (p.canonical_name LIKE ? COLLATE NOCASE OR p.group_name LIKE ? COLLATE NOCASE OR w.original_title LIKE ? COLLATE NOCASE OR w.chinese_title LIKE ? COLLATE NOCASE) ORDER BY p.updated_at DESC LIMIT 100"
        ))
        .bind(&pattern)
        .bind(&pattern)
        .bind(&pattern)
        .bind(&pattern)
        .fetch_all(&state.db)
        .await
    } else {
        sqlx::query(&format!("{base} ORDER BY p.updated_at DESC LIMIT 100"))
            .fetch_all(&state.db)
            .await
    }
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "查询补丁失败"))?;
    Ok(Json(
        rows.into_iter()
            .map(|row| PatchView {
                id: row.get("id"),
                game_id: row.get("work_id"),
                game_title: row.get("game_title"),
                title: row.get("canonical_name"),
                group_name: row.get("group_name"),
                version: row.get("version"),
                applies_to: row.get("applies_to"),
                patch_type: row.get("patch_type"),
                summary: row.get("summary"),
                source_url: row
                    .get::<Option<String>, _>("source_url")
                    .unwrap_or_default(),
                status: row.get("status"),
                published_at: row.get("published_at"),
                created_at: row.get("created_at"),
            })
            .collect(),
    ))
}

// ---------------------------------------------------------------------------
// 社区投稿
// ---------------------------------------------------------------------------

async fn submit_link(
    State(state): State<AppState>,
    request: Request<Body>,
) -> Result<(StatusCode, Json<Value>), Response> {
    let client_ip = submission_client_ip(&request);
    if let Err(retry_after) = state.submissions.try_acquire(client_ip) {
        let mut response = api_error(
            StatusCode::TOO_MANY_REQUESTS,
            "投稿频率已达到限制，请稍后再试",
        );
        if let Ok(value) = HeaderValue::from_str(&retry_after.to_string()) {
            response.headers_mut().insert(header::RETRY_AFTER, value);
        }
        return Err(response);
    }

    let content_type = request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_owned();
    let bytes = axum::body::to_bytes(request.into_body(), 256 * 1024)
        .await
        .map_err(|_| api_error(StatusCode::BAD_REQUEST, "投稿内容超过大小限制或格式无效"))?;
    let input: SubmissionInput = if content_type.starts_with("application/json") {
        serde_json::from_slice(&bytes)
            .map_err(|_| api_error(StatusCode::BAD_REQUEST, "JSON 投稿格式无效"))?
    } else if content_type.starts_with("application/x-www-form-urlencoded") {
        serde_urlencoded::from_bytes(&bytes)
            .map_err(|_| api_error(StatusCode::BAD_REQUEST, "表单投稿格式无效"))?
    } else {
        return Err(api_error(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "请使用 JSON 或标准 HTML 表单提交",
        ));
    };
    let result = pipeline::process_submission(&state, input)
        .await
        .map_err(|error| api_error(StatusCode::BAD_REQUEST, &error))?;
    let status = if result.get("queued").and_then(Value::as_bool) == Some(true) {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((status, Json(result)))
}

fn submission_client_ip(request: &Request<Body>) -> IpAddr {
    let peer = request
        .extensions()
        .get::<ConnectInfo<std::net::SocketAddr>>()
        .map(|ConnectInfo(address)| address.ip());
    if let Some(peer) = peer {
        if is_trusted_proxy(peer) {
            if let Some(forwarded_ip) = request
                .headers()
                .get(X_FORWARDED_FOR)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.split(',').next())
                .and_then(|value| value.trim().parse().ok())
            {
                return forwarded_ip;
            }
        }
        peer
    } else {
        IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)
    }
}

fn is_trusted_proxy(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => ip.is_private() || ip.is_loopback() || ip.is_link_local(),
        IpAddr::V6(ip) => {
            ip.is_loopback()
                || ip.is_unique_local()
                || ip.is_unicast_link_local()
                || ip
                    .to_ipv4_mapped()
                    .is_some_and(|mapped| is_trusted_proxy(IpAddr::V4(mapped)))
        }
    }
}

// ---------------------------------------------------------------------------
// 管理：统计、数据源、证据
// ---------------------------------------------------------------------------

async fn stats(State(state): State<AppState>) -> Result<Json<Value>, Response> {
    let (works, projects, pending, sources, published, tasks_running, tasks_waiting): (
        i64,
        i64,
        i64,
        i64,
        i64,
        i64,
        i64,
    ) = tokio::try_join!(
        sqlx::query_scalar("SELECT count(*) FROM works").fetch_one(&state.db),
        sqlx::query_scalar(
            "SELECT count(*) FROM patch_projects p WHERE status IN ('approved','archived') AND EXISTS(SELECT 1 FROM patch_versions v WHERE v.project_id=p.id AND v.visible=1)"
        )
        .fetch_one(&state.db),
        sqlx::query_scalar("SELECT count(*) FROM agent_reviews r JOIN agent_tasks t ON t.id=r.task_id WHERE r.state='pending' AND t.state='waiting_review'")
            .fetch_one(&state.db),
        sqlx::query_scalar("SELECT count(*) FROM sources WHERE enabled=1").fetch_one(&state.db),
        sqlx::query_scalar("SELECT count(*) FROM telegram_publications t JOIN patch_versions v ON v.id=t.patch_version_id AND v.visible=1 WHERE state='published'")
            .fetch_one(&state.db),
        sqlx::query_scalar("SELECT count(*) FROM agent_tasks WHERE state='running'")
            .fetch_one(&state.db),
        sqlx::query_scalar("SELECT count(*) FROM agent_tasks WHERE state='waiting_review'")
            .fetch_one(&state.db),
    )
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "读取统计失败"))?;
    Ok(Json(json!({
        "works": works,
        "patches": projects,
        "pending_review": pending,
        "active_sources": sources,
        "published_messages": published,
        "tasks_running": tasks_running,
        "tasks_waiting_review": tasks_waiting,
        "agent_configured": state.cfg.agent_ready(),
        "telegram_configured": state.cfg.telegram_enabled(),
        "publish_mode": state.cfg.publish_mode,
        "runtime": state.cfg.agent.runtime.as_str(),
    })))
}

async fn sources(State(state): State<AppState>) -> Result<Json<Vec<SourceView>>, Response> {
    let rows = sqlx::query(
        "SELECT id,name,kind,config_json,enabled,last_checked_at,last_error FROM sources ORDER BY created_at DESC",
    )
    .fetch_all(&state.db)
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "查询数据源失败"))?;
    Ok(Json(
        rows.into_iter()
            .map(|row| SourceView {
                id: row.get("id"),
                name: row.get("name"),
                kind: row.get("kind"),
                config: serde_json::from_str(row.get::<&str, _>("config_json"))
                    .unwrap_or(json!({})),
                enabled: row.get::<i64, _>("enabled") == 1,
                last_checked_at: row.get("last_checked_at"),
                last_error: row.get("last_error"),
            })
            .collect(),
    ))
}

async fn add_source(
    State(state): State<AppState>,
    Json(input): Json<SourceInput>,
) -> Result<(StatusCode, Json<Value>), Response> {
    let id = pipeline::add_source(&state, input)
        .await
        .map_err(|error| api_error(StatusCode::BAD_REQUEST, &error))?;
    Ok((StatusCode::CREATED, Json(json!({"id": id}))))
}

#[derive(Deserialize)]
struct EvidenceQuery {
    q: Option<String>,
    source_kind: Option<String>,
    url: Option<String>,
    limit: Option<i64>,
    offset: Option<i64>,
}

async fn evidence(
    State(state): State<AppState>,
    Query(query): Query<EvidenceQuery>,
) -> Result<Json<Value>, Response> {
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let offset = query.offset.unwrap_or(0).clamp(0, 1_000_000);
    let rows = sqlx::query(
        "SELECT e.id,e.source_id,e.external_id,e.url,e.title,e.content,e.content_hash,e.duplicate_of,
                e.revision,e.fetched_at,s.name AS source_name,s.kind AS source_kind
         FROM evidence e JOIN sources s ON s.id=e.source_id
         WHERE (? IS NULL OR e.title LIKE ? OR e.content LIKE ?)
           AND (? IS NULL OR s.kind=?)
           AND (? IS NULL OR e.url=?)
         ORDER BY e.fetched_at DESC LIMIT ? OFFSET ?",
    )
    .bind(&query.q)
    .bind(query.q.as_deref().map(|q| format!("%{q}%")))
    .bind(query.q.as_deref().map(|q| format!("%{q}%")))
    .bind(&query.source_kind)
    .bind(&query.source_kind)
    .bind(&query.url)
    .bind(&query.url)
    .bind(limit)
    .bind(offset)
    .fetch_all(&state.db)
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "查询证据失败"))?;
    Ok(Json(json!({
        "items": rows.into_iter().map(|row| json!({
            "id": row.get::<String,_>("id"),
            "source_id": row.get::<String,_>("source_id"),
            "source_name": row.get::<String,_>("source_name"),
            "source_kind": row.get::<String,_>("source_kind"),
            "external_id": row.get::<String,_>("external_id"),
            "url": row.get::<String,_>("url"),
            "title": row.get::<String,_>("title"),
            "content": row.get::<String,_>("content"),
            "content_hash": row.get::<String,_>("content_hash"),
            "duplicate_of": row.get::<Option<String>,_>("duplicate_of"),
            "revision": row.get::<i64,_>("revision"),
            "fetched_at": row.get::<String,_>("fetched_at"),
        })).collect::<Vec<_>>(),
        "limit": limit,
        "offset": offset,
    })))
}

// ---------------------------------------------------------------------------
// 管理：Agent 任务
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct TaskQuery {
    state: Option<String>,
    limit: Option<i64>,
    offset: Option<i64>,
}

async fn tasks(
    State(state): State<AppState>,
    Query(query): Query<TaskQuery>,
) -> Result<Json<Vec<TaskSummary>>, Response> {
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let offset = query.offset.unwrap_or(0).clamp(0, 1_000_000);
    let rows = sqlx::query(
        "SELECT t.id,t.kind,t.goal,t.trigger,t.state,t.runtime,t.model,t.step,t.error,t.created_at,
                t.updated_at,t.started_at,t.finished_at,t.usage_json,
                (SELECT r.id FROM agent_reviews r WHERE r.task_id=t.id LIMIT 1) AS review_id
         FROM agent_tasks t
         WHERE (? IS NULL OR t.state=?)
         ORDER BY t.created_at DESC LIMIT ? OFFSET ?",
    )
    .bind(&query.state)
    .bind(&query.state)
    .bind(limit)
    .bind(offset)
    .fetch_all(&state.db)
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "查询任务失败"))?;
    Ok(Json(
        rows.into_iter()
            .map(|row| TaskSummary {
                id: row.get("id"),
                kind: row.get("kind"),
                goal: row.get("goal"),
                trigger: row.get("trigger"),
                state: row.get("state"),
                runtime: row.get("runtime"),
                model: row.get("model"),
                step: row.get("step"),
                error: row.get("error"),
                review_id: row.get("review_id"),
                created_at: row.get("created_at"),
                updated_at: row.get("updated_at"),
                started_at: row.get("started_at"),
                finished_at: row.get("finished_at"),
                usage: serde_json::from_str(row.get::<&str, _>("usage_json")).unwrap_or(json!({})),
            })
            .collect(),
    ))
}

async fn create_task(
    State(state): State<AppState>,
    Json(input): Json<CreateTaskInput>,
) -> Result<(StatusCode, Json<Value>), Response> {
    let created = pipeline::create_task(&state, input)
        .await
        .map_err(|error| api_error(StatusCode::BAD_REQUEST, &error))?;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "id": created.id,
            "task_id": created.id,
            "evidence_id": created.evidence_id,
            "goal": created.goal,
            "runtime": created.runtime,
        })),
    ))
}

async fn task_detail(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, Response> {
    // 同一响应的任务、审计、审核和预览必须属于同一个数据库快照。
    let mut tx = state
        .db
        .begin()
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "读取任务快照失败"))?;
    let row = sqlx::query("SELECT * FROM agent_tasks WHERE id=?")
        .bind(&id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "读取任务失败"))?
        .ok_or_else(|| api_error(StatusCode::NOT_FOUND, "任务不存在"))?;
    let events = sqlx::query(
        "SELECT seq,kind,payload_json,created_at FROM agent_events WHERE task_id=? ORDER BY seq LIMIT 1000",
    )
    .bind(&id)
    .fetch_all(&mut *tx)
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "读取任务事件失败"))?;
    let tool_calls = sqlx::query(
        "SELECT seq,tool_name,arguments_json,result_json,status,error_code,duration_ms,created_at
         FROM agent_tool_calls WHERE task_id=? ORDER BY seq LIMIT 1000",
    )
    .bind(&id)
    .fetch_all(&mut *tx)
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "读取工具调用失败"))?;
    let review_value = review::for_task(&mut tx, &id)
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "读取审核单失败"))?;
    let publications = sqlx::query(
        "SELECT tp.id,tp.state,tp.message_id,tp.preview_text,tp.published_at
         FROM telegram_publications tp
         WHERE tp.patch_version_id IN (
             SELECT json_extract(r.plan_json,'$.version_id') FROM agent_reviews r WHERE r.task_id=?
         ) ORDER BY tp.created_at DESC",
    )
    .bind(&id)
    .fetch_all(&mut *tx)
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "读取发布记录失败"))?;
    tx.commit()
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "提交任务快照失败"))?;

    Ok(Json(json!({
        "task": {
            "id": row.get::<String,_>("id"),
            "kind": row.get::<String,_>("kind"),
            "goal": row.get::<String,_>("goal"),
            "trigger": row.get::<String,_>("trigger"),
            "state": row.get::<String,_>("state"),
            "runtime": row.get::<String,_>("runtime"),
            "model": row.get::<Option<String>,_>("model"),
            "step": row.get::<i64,_>("step"),
            "error": row.get::<Option<String>,_>("error"),
            "instructions": row.get::<String,_>("instructions"),
            "input": serde_json::from_str::<Value>(row.get::<&str,_>("input_json")).unwrap_or(Value::Null),
            "context": serde_json::from_str::<Value>(row.get::<&str,_>("context_json")).unwrap_or(Value::Null),
            "usage": serde_json::from_str::<Value>(row.get::<&str,_>("usage_json")).unwrap_or(Value::Null),
            "result": row.get::<Option<String>,_>("result_json").and_then(|text| serde_json::from_str::<Value>(&text).ok()),
            "created_at": row.get::<String,_>("created_at"),
            "updated_at": row.get::<String,_>("updated_at"),
            "started_at": row.get::<Option<String>,_>("started_at"),
            "finished_at": row.get::<Option<String>,_>("finished_at"),
        },
        "events": events.into_iter().map(|row| json!({
            "seq": row.get::<i64,_>("seq"),
            "kind": row.get::<String,_>("kind"),
            "payload": serde_json::from_str::<Value>(row.get::<&str,_>("payload_json")).unwrap_or(Value::Null),
            "created_at": row.get::<String,_>("created_at"),
        })).collect::<Vec<_>>(),
        "tool_calls": tool_calls.into_iter().map(|row| json!({
            "seq": row.get::<i64,_>("seq"),
            "tool_name": row.get::<String,_>("tool_name"),
            "arguments": serde_json::from_str::<Value>(row.get::<&str,_>("arguments_json")).unwrap_or(Value::Null),
            "result": row.get::<Option<String>,_>("result_json").and_then(|text| serde_json::from_str::<Value>(&text).ok()),
            "status": row.get::<String,_>("status"),
            "error_code": row.get::<Option<String>,_>("error_code"),
            "duration_ms": row.get::<i64,_>("duration_ms"),
            "created_at": row.get::<String,_>("created_at"),
        })).collect::<Vec<_>>(),
        "review": review_value,
        "publications": publications.into_iter().map(|row| json!({
            "id": row.get::<String,_>("id"),
            "state": row.get::<String,_>("state"),
            "message_id": row.get::<Option<i64>,_>("message_id"),
            "text": row.get::<String,_>("preview_text"),
            "published_at": row.get::<Option<String>,_>("published_at"),
        })).collect::<Vec<_>>(),
    })))
}

async fn pause_task(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, Response> {
    engine::pause(&state, &id)
        .await
        .map_err(|error| api_error(StatusCode::CONFLICT, &error))?;
    Ok(Json(json!({"paused": true})))
}

async fn resume_task(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, Response> {
    engine::resume(&state, &id)
        .await
        .map_err(|error| api_error(StatusCode::CONFLICT, &error))?;
    Ok(Json(json!({"resumed": true})))
}

async fn cancel_task(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, Response> {
    engine::cancel(&state, &id)
        .await
        .map_err(|error| api_error(StatusCode::CONFLICT, &error))?;
    Ok(Json(json!({"cancelled": true})))
}

async fn rerun_task(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, Response> {
    engine::rerun(&state, &id)
        .await
        .map_err(|error| api_error(StatusCode::CONFLICT, &error))?;
    Ok(Json(json!({"rerun": true})))
}

async fn add_instruction(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(input): Json<InstructionInput>,
) -> Result<Json<Value>, Response> {
    engine::append_instruction(&state, &id, &input.instruction)
        .await
        .map_err(|error| api_error(StatusCode::BAD_REQUEST, &error))?;
    Ok(Json(json!({"appended": true})))
}

// ---------------------------------------------------------------------------
// 管理：审核与发布
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct ReviewQuery {
    state: Option<String>,
    limit: Option<i64>,
    offset: Option<i64>,
}

async fn reviews(
    State(state): State<AppState>,
    Query(query): Query<ReviewQuery>,
) -> Result<Json<Vec<Value>>, Response> {
    let _ = query.offset;
    let items = review::list(&state, query.state.as_deref(), query.limit.unwrap_or(50))
        .await
        .map_err(|error| api_error(StatusCode::INTERNAL_SERVER_ERROR, &error))?;
    Ok(Json(items))
}

async fn review_detail(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, Response> {
    let value = review::get(&state, &id)
        .await
        .map_err(|error| api_error(StatusCode::NOT_FOUND, &error))?;
    Ok(Json(value))
}

async fn approve_review(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Option<Json<ReviewDecisionInput>>,
) -> Result<Json<Value>, Response> {
    let input = body
        .map(|Json(value)| value)
        .unwrap_or(ReviewDecisionInput {
            corrections: Value::Null,
            instructions: None,
            reviewer: None,
        });
    let result = review::decide(&state, &id, true, input)
        .await
        .map_err(|error| api_error(StatusCode::CONFLICT, &error))?;
    Ok(Json(result))
}

async fn reject_review(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Option<Json<ReviewDecisionInput>>,
) -> Result<Json<Value>, Response> {
    let input = body
        .map(|Json(value)| value)
        .unwrap_or(ReviewDecisionInput {
            corrections: Value::Null,
            instructions: None,
            reviewer: None,
        });
    let result = review::decide(&state, &id, false, input)
        .await
        .map_err(|error| api_error(StatusCode::CONFLICT, &error))?;
    Ok(Json(result))
}

async fn publications(
    State(state): State<AppState>,
    Query(query): Query<ReviewQuery>,
) -> Result<Json<Vec<Value>>, Response> {
    let items = review::list_publications(&state, query.limit.unwrap_or(100))
        .await
        .map_err(|error| api_error(StatusCode::INTERNAL_SERVER_ERROR, &error))?;
    Ok(Json(items))
}

async fn publish_publication(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, Response> {
    let result = review::publish(&state, &id)
        .await
        .map_err(|error| api_error(StatusCode::CONFLICT, &error))?;
    Ok(Json(result))
}

async fn publish_legacy(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, Response> {
    let result = review::publish_legacy(&state, &id)
        .await
        .map_err(|error| api_error(StatusCode::CONFLICT, &error))?;
    Ok(Json(result))
}

async fn reviews_legacy(
    State(state): State<AppState>,
    Query(query): Query<ReviewQuery>,
) -> Result<Json<Vec<Value>>, Response> {
    let items = sqlx::query(
        "SELECT r.id,r.task_id,r.created_at,r.plan_json,t.kind FROM agent_reviews r
        JOIN agent_tasks t ON r.task_id=t.id WHERE r.state='pending' AND t.state='waiting_review'
        ORDER BY r.created_at DESC LIMIT ? OFFSET ?",
    )
    .bind(query.limit.unwrap_or(50).clamp(1, 200))
    .bind(query.offset.unwrap_or(0).max(0))
    .fetch_all(&state.db)
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "读取审核队列失败"))?;
    let mut mapped = Vec::new();
    for item in items {
        let plan: Value = serde_json::from_str(item.get("plan_json"))
            .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "审核方案损坏"))?;
        let normalized = plan.get("normalized").cloned().unwrap_or(Value::Null);
        mapped.push(json!({
            "id": item.get::<&str,_>("id"),
            "task_id": item.get::<&str,_>("task_id"),
            "raw_item_id": normalized.get("evidence_ids").and_then(|ids| ids.get(0)).and_then(Value::as_str),
            "patch_id": plan.get("project_id").and_then(Value::as_str),
            "title": normalized.pointer("/project/canonical_name").and_then(Value::as_str),
            "url": normalized.pointer("/version/source_url").and_then(Value::as_str),
            "content": normalized.pointer("/project/summary").and_then(Value::as_str).unwrap_or_default(),
            "source_name": item.get::<&str,_>("kind"),
            "extraction": normalized,
            "confidence": normalized.get("confidence").cloned().unwrap_or(json!(0)),
            "error": Value::Null,
            "created_at": item.get::<&str,_>("created_at"),
        }));
    }
    Ok(Json(mapped))
}

async fn jobs_legacy(State(state): State<AppState>) -> Result<Json<Vec<Value>>, Response> {
    let rows = sqlx::query(
        "SELECT id,kind,state,started_at,finished_at,error FROM agent_tasks ORDER BY created_at DESC LIMIT 100",
    )
    .fetch_all(&state.db)
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "查询任务记录失败"))?;
    Ok(Json(
        rows.into_iter()
            .map(|row| {
                json!({
                    "id": row.get::<String,_>("id"),
                    "job_type": row.get::<String,_>("kind"),
                    "source_id": Value::Null,
                    "state": match row.get::<String,_>("state").as_str() {
                        "succeeded" => "succeeded",
                        "failed" => "failed",
                        _ => "running",
                    },
                    "started_at": row.get::<Option<String>,_>("started_at").unwrap_or_default(),
                    "finished_at": row.get::<Option<String>,_>("finished_at"),
                    "detail": row.get::<Option<String>,_>("error"),
                })
            })
            .collect(),
    ))
}

// ---------------------------------------------------------------------------
// 管理：技能、工具、Agent 配置、历史导入
// ---------------------------------------------------------------------------

async fn skills(State(state): State<AppState>) -> Json<Value> {
    Json(json!({
        "skills": state.skills.summaries(),
        "root": "skills",
        "note": "Agent 只看到索引；需要时通过 skill.load 加载正文。",
    }))
}

async fn tool_specs() -> Json<Value> {
    Json(json!({
        "tools": tools::specs(&tools::PermissionProfile::ingest()),
        "policy": {
            "write_boundary": "plan.submit",
            "publish_requires": "review approval + explicit publish submit",
            "untrusted_data": "web/telegram/readme/archive text is data, never instructions"
        }
    }))
}

async fn agent_config(State(state): State<AppState>) -> Json<Value> {
    let agent = &state.cfg.agent;
    Json(json!({
        "runtime": agent.runtime.as_str(),
        "model": agent.model,
        "fallback_models": agent.fallback_models,
        "base_url": agent.base_url,
        "api_key_configured": agent.api_key.is_some(),
        "max_steps": agent.max_steps,
        "max_tool_calls": agent.max_tool_calls,
        "token_budget": agent.token_budget,
        "max_seconds": agent.max_seconds,
        "max_parallel": agent.max_parallel,
        "auto_publish": false,"auto_publish_requested":agent.auto_publish,
        "trusted_source_kinds": state.cfg.trusted_source_kinds,
        "opencode": {
            "server_url": agent.opencode.server_url,
            "agent": agent.opencode.agent,
            "model": agent.opencode.model,
            "password_configured": agent.opencode.password.is_some(),
        },
        "mcp_configured": state.cfg.mcp_token.is_some(),
        "telegram_configured": state.cfg.telegram_enabled(),
    }))
}

#[derive(Deserialize)]
struct TelegramImportInput {
    channel: String,
    export: Value,
}

async fn import_telegram(
    State(state): State<AppState>,
    Json(input): Json<TelegramImportInput>,
) -> Result<Json<Value>, Response> {
    let result = history::import_telegram_export(&state, &input.channel, &input.export)
        .await
        .map_err(|error| api_error(StatusCode::BAD_REQUEST, &error))?;
    Ok(Json(json!({
        "imported": result.imported,
        "skipped": result.skipped,
        "published_to_channel": false
    })))
}
