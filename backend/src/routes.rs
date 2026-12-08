// SPDX-License-Identifier: MPL-2.0
// License terms: https://www.mozilla.org/MPL/2.0/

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
use uuid::Uuid;

use crate::{
    history,
    models::{ApiError, GameView, PatchView, ReviewView, SourceInput, SourceView, SubmissionInput},
    pipeline::{self, extraction_from_value, validate_public_link},
    providers::SourceRow,
    state::AppState,
    vndb,
};

/// `http` crate 未提供 `X-Forwarded-For` 的 header 常量，这里显式声明。
const X_FORWARDED_FOR: &str = "x-forwarded-for";

/// Telegram Bot API 的消息文本上限（以字符计）。
const TELEGRAM_MESSAGE_LIMIT: usize = 4096;
/// Telegram Bot API 的图注（caption）上限（以字符计）。
const TELEGRAM_CAPTION_LIMIT: usize = 1024;

pub fn router(state: AppState) -> Router {
    let admin = Router::new()
        .route("/stats", get(stats))
        .route("/review", get(reviews))
        .route("/review/{id}/approve", post(approve_review))
        .route("/review/{id}/reject", post(reject_review))
        .route("/sources", get(sources).post(add_source))
        .route("/jobs", get(jobs))
        .route("/import/telegram", post(import_telegram))
        .route("/publish/{id}", post(publish_patch))
        .layer(DefaultBodyLimit::max(50 * 1024 * 1024))
        .route_layer(middleware::from_fn_with_state(state.clone(), require_admin));

    Router::new()
        .route("/api/health", get(health))
        .route("/api/games", get(games))
        .route("/api/patches", get(patches))
        .route("/api/submissions", post(submit_link))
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
    Json(json!({"status":"ok"}))
}

async fn stats(State(state): State<AppState>) -> Result<Json<Value>, Response> {
    let (games, patches, pending, sources, published): (i64, i64, i64, i64, i64) =
        tokio::try_join!(
            sqlx::query_scalar("SELECT count(*) FROM games").fetch_one(&state.db),
            sqlx::query_scalar("SELECT count(*) FROM patches").fetch_one(&state.db),
            sqlx::query_scalar("SELECT count(*) FROM review_queue WHERE state='pending'")
                .fetch_one(&state.db),
            sqlx::query_scalar("SELECT count(*) FROM sources WHERE enabled=1").fetch_one(&state.db),
            sqlx::query_scalar("SELECT count(*) FROM publish_records WHERE is_imported=0")
                .fetch_one(&state.db),
        )
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "读取统计失败"))?;
    Ok(Json(json!({
        "games":games, "patches":patches, "pending_review":pending, "active_sources":sources,
        "published_messages":published, "ai_configured":state.cfg.ai_enabled(),
        "telegram_configured":state.cfg.telegram_enabled(), "publish_mode":state.cfg.publish_mode
    })))
}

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

async fn games(
    State(state): State<AppState>,
    Query(query): Query<SearchQuery>,
) -> Result<Json<Vec<GameView>>, Response> {
    let columns = "g.id, g.original_title, g.chinese_title, g.english_title, g.cover_url, g.developer, g.release_date, g.vndb_id, g.aliases_json, count(p.id) AS patch_count";
    let rows = if let Some(q) = query.q.as_deref().filter(|v| !v.trim().is_empty()) {
        if q.len() > 200 {
            return Err(api_error(StatusCode::BAD_REQUEST, "搜索词不能超过 200 个字节"));
        }
        let pattern = format!("%{}%", q.trim());
        let fts = fts_prefix_query(q);
        let sql = format!("SELECT {columns} FROM games g LEFT JOIN patches p ON p.game_id=g.id WHERE g.rowid IN (SELECT rowid FROM games_fts WHERE games_fts MATCH ?) OR g.original_title LIKE ? COLLATE NOCASE OR g.chinese_title LIKE ? COLLATE NOCASE OR g.english_title LIKE ? COLLATE NOCASE OR g.developer LIKE ? COLLATE NOCASE OR g.aliases_json LIKE ? COLLATE NOCASE GROUP BY g.id ORDER BY g.updated_at DESC LIMIT 100");
        match sqlx::query(&sql).bind(&fts).bind(&pattern).bind(&pattern).bind(&pattern).bind(&pattern).bind(&pattern).fetch_all(&state.db).await {
            Ok(rows) => Ok(rows),
            Err(_) => {
                let fallback = format!("SELECT {columns} FROM games g LEFT JOIN patches p ON p.game_id=g.id WHERE g.original_title LIKE ? COLLATE NOCASE OR g.chinese_title LIKE ? COLLATE NOCASE OR g.english_title LIKE ? COLLATE NOCASE OR g.developer LIKE ? COLLATE NOCASE OR g.aliases_json LIKE ? COLLATE NOCASE GROUP BY g.id ORDER BY g.updated_at DESC LIMIT 100");
                sqlx::query(&fallback).bind(&pattern).bind(&pattern).bind(&pattern).bind(&pattern).bind(&pattern).fetch_all(&state.db).await
            }
        }
    } else {
        let sql = format!("SELECT {columns} FROM games g LEFT JOIN patches p ON p.game_id=g.id GROUP BY g.id ORDER BY g.updated_at DESC LIMIT 100");
        sqlx::query(&sql).fetch_all(&state.db).await
    }.map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "查询游戏失败"))?;
    Ok(Json(
        rows.into_iter()
            .map(|r| GameView {
                id: r.get("id"),
                original_title: r.get("original_title"),
                chinese_title: r.get("chinese_title"),
                english_title: r.get("english_title"),
                cover_url: r.get("cover_url"),
                developer: r.get("developer"),
                release_date: r.get("release_date"),
                vndb_id: r.get("vndb_id"),
                aliases: serde_json::from_str(r.get::<&str, _>("aliases_json")).unwrap_or_default(),
                patch_count: r.get("patch_count"),
            })
            .collect(),
    ))
}

async fn patches(
    State(state): State<AppState>,
    Query(query): Query<SearchQuery>,
) -> Result<Json<Vec<PatchView>>, Response> {
    let rows = if let Some(q) = query.q.as_deref().filter(|v| !v.trim().is_empty()) {
        let pattern = format!("%{}%", q.trim());
        sqlx::query("SELECT p.id,p.game_id,COALESCE(g.chinese_title,g.original_title,g.english_title) AS game_title,p.title,p.group_name,p.version,p.applies_to,p.patch_type,p.summary,p.source_url,p.status,p.published_at,p.created_at FROM patches p LEFT JOIN games g ON g.id=p.game_id WHERE p.title LIKE ? COLLATE NOCASE OR p.group_name LIKE ? COLLATE NOCASE OR g.original_title LIKE ? COLLATE NOCASE OR g.chinese_title LIKE ? COLLATE NOCASE OR g.english_title LIKE ? COLLATE NOCASE ORDER BY p.updated_at DESC LIMIT 100")
            .bind(&pattern).bind(&pattern).bind(&pattern).bind(&pattern).bind(&pattern).fetch_all(&state.db).await
    } else {
        sqlx::query("SELECT p.id,p.game_id,COALESCE(g.chinese_title,g.original_title,g.english_title) AS game_title,p.title,p.group_name,p.version,p.applies_to,p.patch_type,p.summary,p.source_url,p.status,p.published_at,p.created_at FROM patches p LEFT JOIN games g ON g.id=p.game_id ORDER BY p.updated_at DESC LIMIT 100")
            .fetch_all(&state.db).await
    }.map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "查询补丁失败"))?;
    Ok(Json(
        rows.into_iter()
            .map(|r| PatchView {
                id: r.get("id"),
                game_id: r.get("game_id"),
                game_title: r.get("game_title"),
                title: r.get("title"),
                group_name: r.get("group_name"),
                version: r.get("version"),
                applies_to: r.get("applies_to"),
                patch_type: r.get("patch_type"),
                summary: r.get("summary"),
                source_url: r.get("source_url"),
                status: r.get("status"),
                published_at: r.get("published_at"),
                created_at: r.get("created_at"),
            })
            .collect(),
    ))
}

#[derive(Deserialize)]
struct ReviewQuery {
    limit: Option<i64>,
    offset: Option<i64>,
}

async fn reviews(
    State(state): State<AppState>,
    Query(query): Query<ReviewQuery>,
) -> Result<Json<Vec<ReviewView>>, Response> {
    let limit = query.limit.unwrap_or(50).clamp(1, 100);
    let offset = query.offset.unwrap_or(0).clamp(0, 1_000_000);
    let rows = sqlx::query("SELECT q.id,q.raw_item_id,q.patch_id,q.extraction_json,q.confidence,q.error,q.created_at,r.title,r.url,r.content,s.name AS source_name FROM review_queue q JOIN raw_items r ON r.id=q.raw_item_id JOIN sources s ON s.id=r.source_id WHERE q.state='pending' ORDER BY q.created_at DESC, q.id DESC LIMIT ? OFFSET ?")
        .bind(limit).bind(offset)
        .fetch_all(&state.db).await.map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "查询审核队列失败"))?;
    Ok(Json(
        rows.into_iter()
            .map(|r| ReviewView {
                id: r.get("id"),
                raw_item_id: r.get("raw_item_id"),
                patch_id: r.get("patch_id"),
                title: r.get("title"),
                url: r.get("url"),
                content: r.get("content"),
                source_name: r.get("source_name"),
                extraction: serde_json::from_str(r.get::<&str, _>("extraction_json"))
                    .unwrap_or(Value::Null),
                confidence: r.get("confidence"),
                error: r.get("error"),
                created_at: r.get("created_at"),
            })
            .collect(),
    ))
}

async fn sources(State(state): State<AppState>) -> Result<Json<Vec<SourceView>>, Response> {
    let rows = sqlx::query("SELECT id,name,kind,config_json,enabled,last_checked_at,last_error FROM sources ORDER BY created_at DESC")
        .fetch_all(&state.db).await.map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "查询数据源失败"))?;
    Ok(Json(
        rows.into_iter()
            .map(|r| SourceView {
                id: r.get("id"),
                name: r.get("name"),
                kind: r.get("kind"),
                config: serde_json::from_str(r.get::<&str, _>("config_json")).unwrap_or(json!({})),
                enabled: r.get::<i64, _>("enabled") == 1,
                last_checked_at: r.get("last_checked_at"),
                last_error: r.get("last_error"),
            })
            .collect(),
    ))
}

async fn add_source(
    State(state): State<AppState>,
    Json(input): Json<SourceInput>,
) -> Result<(StatusCode, Json<Value>), Response> {
    let name = input.name.trim();
    if name.is_empty() || name.len() > 120 || input.config.to_string().len() > 8192 {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "数据源名称或配置长度无效",
        ));
    }
    if !matches!(
        input.kind.as_str(),
        "github_releases" | "rss" | "atom" | "manual" | "community" | "website" | "telegram"
    ) {
        return Err(api_error(StatusCode::BAD_REQUEST, "不支持的数据源类型"));
    }
    match input.kind.as_str() {
        "github_releases" => {
            let repo = input
                .config
                .get("repo")
                .and_then(Value::as_str)
                .unwrap_or("");
            let parts: Vec<_> = repo.split('/').collect();
            if parts.len() != 2
                || parts.iter().any(|p| {
                    p.is_empty()
                        || !p
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
                })
            {
                return Err(api_error(
                    StatusCode::BAD_REQUEST,
                    "GitHub 配置需要 repo: owner/repo",
                ));
            }
        }
        "rss" | "atom" => {
            let url = input
                .config
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or("");
            let parsed =
                validate_public_link(url).map_err(|e| api_error(StatusCode::BAD_REQUEST, &e))?;
            if parsed.scheme() != "https" {
                return Err(api_error(
                    StatusCode::BAD_REQUEST,
                    "RSS/Atom 地址必须使用 HTTPS",
                ));
            }
        }
        _ => {}
    }
    let id = Uuid::new_v4().to_string();
    sqlx::query("INSERT INTO sources(id,name,kind,config_json,enabled) VALUES (?,?,?,?,?)")
        .bind(&id)
        .bind(name)
        .bind(&input.kind)
        .bind(input.config.to_string())
        .bind(if input.enabled { 1_i64 } else { 0_i64 })
        .execute(&state.db)
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "保存数据源失败"))?;
    Ok((StatusCode::CREATED, Json(json!({"id":id}))))
}

fn submission_client_ip(request: &Request<Body>) -> std::net::IpAddr {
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
        std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)
    }
}

fn is_trusted_proxy(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(ip) => ip.is_private() || ip.is_loopback() || ip.is_link_local(),
        std::net::IpAddr::V6(ip) => {
            ip.is_loopback()
                || ip.is_unique_local()
                || ip.is_unicast_link_local()
                || ip
                    .to_ipv4_mapped()
                    .is_some_and(|mapped| is_trusted_proxy(std::net::IpAddr::V4(mapped)))
        }
    }
}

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
        .and_then(|v| v.to_str().ok())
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
    let url = validate_public_link(input.url.trim())
        .map_err(|e| api_error(StatusCode::BAD_REQUEST, &e))?;
    let title = if input.title.trim().is_empty() {
        url.host_str().unwrap_or("社区投稿").to_owned()
    } else {
        input.title.trim().to_owned()
    };
    if title.len() > 1000 || input.body.len() > 200_000 {
        return Err(api_error(StatusCode::BAD_REQUEST, "标题或正文超出允许范围"));
    }
    let source_id = "community-submissions";
    sqlx::query("INSERT OR IGNORE INTO sources(id,name,kind,config_json,enabled) VALUES (?, '社区投稿', 'community', '{}', 0)")
        .bind(source_id).execute(&state.db).await.map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "创建投稿来源失败"))?;
    let source = SourceRow {
        id: source_id.into(),
        kind: "community".into(),
        config: json!({}),
    };
    let external_id = format!("submission:{}", url.as_str());
    let inserted = pipeline::process_item(
        &state,
        &source,
        crate::providers::IncomingItem {
            external_id,
            url: url.to_string(),
            title: title.to_owned(),
            content: input.body,
        },
    )
    .await
    .map_err(|e| api_error(StatusCode::BAD_REQUEST, &e))?;
    Ok((
        if inserted {
            StatusCode::CREATED
        } else {
            StatusCode::OK
        },
        Json(json!({"accepted":true,"queued":inserted})),
    ))
}

#[derive(Deserialize)]
struct ApproveInput {
    extraction: Option<Value>,
}

async fn approve_review(
    State(state): State<AppState>,
    Path(review_id): Path<String>,
    body: Option<Json<ApproveInput>>,
) -> Result<Json<Value>, Response> {
    let review = sqlx::query("SELECT q.raw_item_id,q.extraction_json,q.state,r.source_id,r.url,r.title,r.content,r.content_hash FROM review_queue q JOIN raw_items r ON r.id=q.raw_item_id WHERE q.id=?")
        .bind(&review_id).fetch_optional(&state.db).await.map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "读取审核项失败"))?
        .ok_or_else(|| api_error(StatusCode::NOT_FOUND, "审核项不存在"))?;
    if review.get::<String, _>("state") != "pending" {
        return Err(api_error(StatusCode::CONFLICT, "审核项已处理"));
    }
    let extraction_json: String = review.get("extraction_json");
    let extraction_value = body
        .and_then(|Json(value)| value.extraction)
        .unwrap_or_else(|| serde_json::from_str(&extraction_json).unwrap_or(json!({})));
    let extraction = extraction_from_value(extraction_value).unwrap_or(crate::models::Extraction {
        original_title: None,
        chinese_title: None,
        english_title: None,
        group_name: None,
        patch_title: None,
        version: None,
        applies_to: None,
        patch_type: None,
        summary_zh: None,
        install_instructions: None,
        cover_url: None,
        vndb_id: None,
        is_update: false,
        confidence: 0.0,
    });
    let raw_id: String = review.get("raw_item_id");
    let source_id: String = review.get("source_id");
    let source_url: String = review.get("url");
    let raw_title: String = review.get("title");
    let content_hash: String = review.get("content_hash");
    let patch_title = extraction
        .patch_title
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| raw_title.clone());
    let requested_vndb_id = extraction.vndb_id.as_deref();
    let lookup_title = extraction
        .original_title
        .as_deref()
        .or(extraction.chinese_title.as_deref())
        .or(extraction.english_title.as_deref())
        .unwrap_or("");
    let metadata = if !lookup_title.trim().is_empty() || requested_vndb_id.is_some() {
        vndb::find_game(&state.http, lookup_title, requested_vndb_id).await
    } else {
        None
    };
    let original_title = extraction
        .original_title
        .clone()
        .or_else(|| metadata.as_ref().and_then(|game| game.title_jp.clone()));
    let chinese_title = extraction.chinese_title.clone();
    let english_title = extraction
        .english_title
        .clone()
        .or_else(|| metadata.as_ref().and_then(|game| game.title.clone()));
    let cover_url = metadata.as_ref().and_then(|game| game.image_url.clone());
    let developer = metadata.as_ref().and_then(|game| game.developer.clone());
    let release_date = metadata.as_ref().and_then(|game| game.released.clone());
    let vndb_id = metadata.as_ref().map(|game| game.id.clone());
    let mut match_names: Vec<String> = [
        original_title.as_deref(),
        chinese_title.as_deref(),
        english_title.as_deref(),
    ]
    .into_iter()
    .flatten()
    .filter(|name| !name.trim().is_empty())
    .map(str::to_owned)
    .collect();
    if let Some(game) = &metadata {
        match_names.extend(game.aliases.iter().cloned());
    }

    let mut tx = state
        .db
        .begin()
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "开始审核事务失败"))?;
    let game_name = chinese_title
        .as_deref()
        .or(original_title.as_deref())
        .or(english_title.as_deref());
    let mut game_id: Option<String> = None;
    if let Some(id) = vndb_id.as_deref() {
        game_id = sqlx::query_scalar("SELECT id FROM games WHERE vndb_id=?")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "匹配游戏失败"))?;
    }
    for name in &match_names {
        if game_id.is_some() {
            break;
        }
        game_id = sqlx::query_scalar("SELECT id FROM games WHERE lower(original_title)=lower(?) OR lower(chinese_title)=lower(?) OR lower(english_title)=lower(?) LIMIT 1")
            .bind(name).bind(name).bind(name).fetch_optional(&mut *tx).await
            .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "匹配游戏失败"))?;
    }
    if game_id.is_none() && !match_names.is_empty() {
        let normalized_names: Vec<String> = match_names
            .iter()
            .map(|name| vndb::normalize(name))
            .collect();
        let known_games = sqlx::query("SELECT id,aliases_json FROM games")
            .fetch_all(&mut *tx)
            .await
            .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "读取游戏别名失败"))?;
        for row in known_games {
            let aliases: Vec<String> =
                serde_json::from_str(row.get::<&str, _>("aliases_json")).unwrap_or_default();
            if aliases
                .iter()
                .any(|alias| normalized_names.contains(&vndb::normalize(alias)))
            {
                game_id = Some(row.get("id"));
                break;
            }
        }
    }
    let mut aliases: Vec<String> = metadata
        .as_ref()
        .map(|game| game.aliases.clone())
        .unwrap_or_default();
    if let Some(id) = &game_id {
        let existing_aliases: Option<String> =
            sqlx::query_scalar("SELECT aliases_json FROM games WHERE id=?")
                .bind(id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "读取游戏别名失败"))?;
        if let Some(existing) = existing_aliases {
            aliases.extend(serde_json::from_str::<Vec<String>>(&existing).unwrap_or_default());
        }
    }
    let mut normalized_aliases = Vec::new();
    aliases.retain(|alias| {
        let normalized = vndb::normalize(alias);
        if normalized.is_empty() || normalized_aliases.contains(&normalized) {
            false
        } else {
            normalized_aliases.push(normalized);
            true
        }
    });
    let aliases_json = serde_json::to_string(&aliases).unwrap_or_else(|_| "[]".into());
    if game_name.is_some() || vndb_id.is_some() {
        if let Some(id) = &game_id {
            sqlx::query("UPDATE games SET original_title=COALESCE(?,original_title),chinese_title=COALESCE(?,chinese_title),english_title=COALESCE(?,english_title),cover_url=COALESCE(?,cover_url),developer=COALESCE(?,developer),release_date=COALESCE(?,release_date),vndb_id=COALESCE(?,vndb_id),aliases_json=?,updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?")
                .bind(&original_title).bind(&chinese_title).bind(&english_title).bind(&cover_url)
                .bind(&developer).bind(&release_date).bind(&vndb_id).bind(&aliases_json).bind(id)
                .execute(&mut *tx).await.map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "更新游戏失败"))?;
        } else {
            let id = Uuid::new_v4().to_string();
            sqlx::query("INSERT INTO games(id,original_title,chinese_title,english_title,cover_url,developer,release_date,vndb_id,aliases_json) VALUES (?,?,?,?,?,?,?,?,?)")
                .bind(&id).bind(&original_title).bind(&chinese_title).bind(&english_title).bind(&cover_url)
                .bind(&developer).bind(&release_date).bind(&vndb_id).bind(&aliases_json)
                .execute(&mut *tx).await.map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "创建游戏失败"))?;
            game_id = Some(id);
        }
    }
    let existing: Option<String> = sqlx::query_scalar("SELECT id FROM patches WHERE source_url=?")
        .bind(&source_url)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "查找已有补丁失败"))?;
    let patch_id = existing.unwrap_or_else(|| Uuid::new_v4().to_string());
    if sqlx::query("SELECT 1 FROM patches WHERE id=?")
        .bind(&patch_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "查找补丁失败"))?
        .is_some()
    {
        sqlx::query("UPDATE patches SET game_id=COALESCE(?,game_id),title=?,group_name=COALESCE(?,group_name),version=COALESCE(?,version),applies_to=COALESCE(?,applies_to),patch_type=COALESCE(?,patch_type),summary=COALESCE(?,summary),install_instructions=COALESCE(?,install_instructions),cover_url=COALESCE(?,cover_url),updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?")
            .bind(&game_id).bind(&patch_title).bind(&extraction.group_name).bind(&extraction.version).bind(&extraction.applies_to)
            .bind(&extraction.patch_type).bind(&extraction.summary_zh).bind(&extraction.install_instructions).bind(&cover_url)
            .bind(&patch_id).execute(&mut *tx).await.map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "更新补丁失败"))?;
    } else {
        sqlx::query("INSERT INTO patches(id,game_id,title,group_name,version,applies_to,patch_type,summary,install_instructions,source_url,cover_url) VALUES (?,?,?,?,?,?,?,?,?,?,?)")
            .bind(&patch_id).bind(&game_id).bind(&patch_title).bind(&extraction.group_name).bind(&extraction.version)
            .bind(&extraction.applies_to).bind(&extraction.patch_type).bind(&extraction.summary_zh).bind(&extraction.install_instructions)
            .bind(&source_url).bind(&cover_url).execute(&mut *tx).await
            .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "创建补丁失败"))?;
    }
    sqlx::query("INSERT OR IGNORE INTO patch_versions(id,patch_id,version,applies_to,source_url,content_hash,raw_item_id) VALUES (?,?,?,?,?,?,?)")
        .bind(Uuid::new_v4().to_string()).bind(&patch_id).bind(&extraction.version).bind(&extraction.applies_to)
        .bind(&source_url).bind(&content_hash).bind(&raw_id).execute(&mut *tx).await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "保存补丁版本失败"))?;
    sqlx::query(
        "INSERT OR IGNORE INTO patch_sources(patch_id,source_id,raw_item_id) VALUES (?,?,?)",
    )
    .bind(&patch_id)
    .bind(&source_id)
    .bind(&raw_id)
    .execute(&mut *tx)
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "关联补丁来源失败"))?;
    sqlx::query("INSERT OR IGNORE INTO patch_sources(patch_id,source_id,raw_item_id) SELECT ?,source_id,id FROM raw_items WHERE duplicate_of=?")
        .bind(&patch_id).bind(&raw_id).execute(&mut *tx).await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "关联重复来源失败"))?;
    sqlx::query("UPDATE review_queue SET state='approved',patch_id=?,reviewed_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?")
        .bind(&patch_id).bind(&review_id).execute(&mut *tx).await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "更新审核状态失败"))?;
    tx.commit()
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "提交审核事务失败"))?;
    let publication = if state.cfg.publish_mode != "manual" && state.cfg.telegram_enabled() {
        Some(
            match publish_patch(State(state.clone()), Path(patch_id.clone())).await {
                Ok(Json(result)) => json!({"published":true,"message_id":result.get("message_id")}),
                Err(_) => {
                    json!({"published":false,"error":"补丁已审核，但 Telegram 发布失败；可从补丁列表重试。"})
                }
            },
        )
    } else {
        None
    };
    Ok(Json(
        json!({"approved":true,"patch_id":patch_id,"publication":publication}),
    ))
}

pub async fn auto_approve_review(state: AppState, review_id: String) -> Result<(), String> {
    match approve_review(State(state), Path(review_id), None).await {
        Ok(Json(result))
            if result.get("approved").and_then(Value::as_bool) == Some(true)
                && result
                    .get("publication")
                    .and_then(|v| v.get("published"))
                    .and_then(Value::as_bool)
                    != Some(false) =>
        {
            Ok(())
        }
        _ => Err("自动审核或发布失败".into()),
    }
}

async fn reject_review(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, Response> {
    let result = sqlx::query("UPDATE review_queue SET state='rejected',reviewed_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=? AND state='pending'")
        .bind(id).execute(&state.db).await.map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "更新审核状态失败"))?;
    if result.rows_affected() == 0 {
        return Err(api_error(StatusCode::NOT_FOUND, "待审核项不存在"));
    }
    Ok(Json(json!({"rejected":true})))
}

async fn jobs(State(state): State<AppState>) -> Result<Json<Vec<Value>>, Response> {
    let rows = sqlx::query("SELECT id,job_type,source_id,state,started_at,finished_at,detail FROM job_runs ORDER BY started_at DESC LIMIT 100")
        .fetch_all(&state.db).await.map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "查询任务记录失败"))?;
    Ok(Json(rows.into_iter().map(|r| json!({
        "id":r.get::<String,_>("id"), "job_type":r.get::<String,_>("job_type"),
        "source_id":r.get::<Option<String>,_>("source_id"), "state":r.get::<String,_>("state"),
        "started_at":r.get::<String,_>("started_at"), "finished_at":r.get::<Option<String>,_>("finished_at"),
        "detail":r.get::<Option<String>,_>("detail")
    })).collect()))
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
    Ok(Json(
        json!({"imported":result.imported,"skipped":result.skipped,"published_to_channel":false}),
    ))
}

async fn publish_patch(
    State(state): State<AppState>,
    Path(patch_id): Path<String>,
) -> Result<Json<Value>, Response> {
    if !state.cfg.telegram_enabled() {
        return Err(api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "请先配置 Telegram Bot 和频道 ID",
        ));
    }
    let patch = sqlx::query("SELECT p.id,p.title,p.group_name,p.version,p.applies_to,p.patch_type,p.summary,p.source_url,p.cover_url,COALESCE(g.chinese_title,g.original_title,g.english_title) AS game_title FROM patches p LEFT JOIN games g ON g.id=p.game_id WHERE p.id=?")
        .bind(&patch_id).fetch_optional(&state.db).await.map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "读取补丁失败"))?
        .ok_or_else(|| api_error(StatusCode::NOT_FOUND, "补丁不存在"))?;
    let title = patch
        .get::<Option<String>, _>("game_title")
        .unwrap_or_else(|| patch.get("title"));
    let source_url: String = patch.get("source_url");
    let mut text = format!("<b>{}</b>", html_escape(&title));
    // 以下正文不带链接；链接由固定后缀拼接，裁剪时不会丢失或写坏 href。
    if let Some(v) = patch.get::<Option<String>, _>("version") {
        text.push_str(&format!("\n版本：{}", html_escape(&v)));
    }
    if let Some(v) = patch.get::<Option<String>, _>("applies_to") {
        text.push_str(&format!("\n适用版本：{}", html_escape(&v)));
    }
    if let Some(v) = patch.get::<Option<String>, _>("group_name") {
        text.push_str(&format!("\n汉化组：{}", html_escape(&v)));
    }
    if let Some(v) = patch.get::<Option<String>, _>("patch_type") {
        text.push_str(&format!("\n类型：{}", html_escape(&v)));
    }
    if let Some(v) = patch.get::<Option<String>, _>("summary") {
        text.push_str(&format!("\n\n{}", html_escape(&v)));
    }
    let link_suffix = format!(
        "\n\n<a href=\"{}\">原始发布地址</a>",
        html_escape(&source_url)
    );
    let message_text = telegram_limited_text(&text, &link_suffix, TELEGRAM_MESSAGE_LIMIT);
    let caption_text = telegram_limited_text(&text, &link_suffix, TELEGRAM_CAPTION_LIMIT);
    let chat_id = state.cfg.telegram_chat_id.as_deref().unwrap_or_default();
    let token = state.cfg.telegram_bot_token.as_deref().unwrap_or_default();
    let previous = latest_publish_record(&state.db, &patch_id, chat_id)
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "查询历史发布失败"))?;
    let (method, body, previous_id) = if let Some(row) = previous {
        let response_json: String = row.get("response_json");
        let old: Value = serde_json::from_str(&response_json).unwrap_or(Value::Null);
        let has_photo = old
            .get("has_photo")
            .and_then(Value::as_bool)
            .or_else(|| {
                old.pointer("/result/photo")
                    .and_then(Value::as_array)
                    .map(|photos| !photos.is_empty())
            })
            .unwrap_or(false);
        let (method, fitted) = if has_photo {
            ("editMessageCaption", caption_text.clone())
        } else {
            ("editMessageText", message_text.clone())
        };
        let mut body = json!({"chat_id":chat_id,"message_id":row.get::<i64,_>("message_id"),"parse_mode":"HTML","disable_web_page_preview":true});
        if has_photo {
            body["caption"] = json!(fitted);
        } else {
            body["text"] = json!(fitted);
        }
        (method, body, true)
    } else {
        let cover = patch
            .get::<Option<String>, _>("cover_url")
            .filter(|v| v.starts_with("https://"));
        if let Some(photo) = cover {
            (
                "sendPhoto",
                json!({"chat_id":chat_id,"photo":photo,"caption":caption_text.clone(),"parse_mode":"HTML"}),
                false,
            )
        } else {
            (
                "sendMessage",
                json!({"chat_id":chat_id,"text":message_text.clone(),"parse_mode":"HTML","disable_web_page_preview":true}),
                false,
            )
        }
    };
    let endpoint = format!("https://api.telegram.org/bot{token}/{method}");
    let mut response = state
        .http
        .post(&endpoint)
        .json(&body)
        .send()
        .await
        .map_err(|_| api_error(StatusCode::BAD_GATEWAY, "Telegram Bot API 请求失败"))?;
    let mut response_json: Value = response.json().await.unwrap_or(Value::Null);
    if response_json.get("ok").and_then(Value::as_bool) != Some(true) && method == "sendPhoto" {
        let fallback = json!({"chat_id":chat_id,"text":message_text,"parse_mode":"HTML","disable_web_page_preview":true});
        response = state
            .http
            .post(format!("https://api.telegram.org/bot{token}/sendMessage"))
            .json(&fallback)
            .send()
            .await
            .map_err(|_| api_error(StatusCode::BAD_GATEWAY, "Telegram Bot API 请求失败"))?;
        response_json = response.json().await.unwrap_or(Value::Null);
    }
    if response_json.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(api_error(
            StatusCode::BAD_GATEWAY,
            "Telegram 拒绝了这次发布请求；请检查 Bot 权限和消息内容",
        ));
    }
    let result = response_json.get("result").cloned().unwrap_or(Value::Null);
    let message_id = result
        .get("message_id")
        .and_then(Value::as_i64)
        .ok_or_else(|| api_error(StatusCode::BAD_GATEWAY, "Telegram 响应缺少消息编号"))?;
    sqlx::query("INSERT INTO publish_records(id,patch_id,chat_id,message_id,response_json) VALUES (?,?,?,?,?)")
        .bind(Uuid::new_v4().to_string()).bind(&patch_id).bind(chat_id).bind(message_id).bind(response_json.to_string())
        .execute(&state.db).await.map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "保存发布记录失败"))?;
    sqlx::query("UPDATE patches SET status='published',published_at=strftime('%Y-%m-%dT%H:%M:%fZ','now'),updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?")
        .bind(&patch_id).execute(&state.db).await.map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "更新补丁状态失败"))?;
    Ok(Json(
        json!({"published":true,"updated_existing":previous_id,"message_id":message_id}),
    ))
}

async fn latest_publish_record(
    db: &sqlx::SqlitePool,
    patch_id: &str,
    chat_id: &str,
) -> Result<Option<sqlx::sqlite::SqliteRow>, sqlx::Error> {
    sqlx::query("SELECT message_id,response_json FROM publish_records WHERE patch_id=? AND chat_id=? ORDER BY published_at DESC LIMIT 1")
        .bind(patch_id)
        .bind(chat_id)
        .fetch_optional(db)
        .await
}

/// 按 Telegram 的长度上限裁剪正文，并在末尾保留有效的原始发布链接。
fn telegram_limited_text(body: &str, link_suffix: &str, limit: usize) -> String {
    let suffix_len = link_suffix.chars().count();
    if suffix_len >= limit {
        // 链接本身已超限，优先保证正文合法，放弃追加链接。
        return body.chars().take(limit).collect();
    }
    if body.chars().count() + suffix_len <= limit {
        return format!("{body}{link_suffix}");
    }

    let budget = limit - suffix_len;
    let mut head: String = body.chars().take(budget).collect();
    // 尽量在空白处截断，并避免留下未闭合的 HTML 标签或转义实体。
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
    head.push_str(link_suffix);
    head
}

fn html_escape(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        config::Config,
        pipeline,
        providers::{IncomingItem, SourceRow},
    };
    use axum::body::{to_bytes, Body};
    use serde_json::json;
    use sqlx::{sqlite::SqliteConnectOptions, SqlitePool};
    use std::time::Duration;
    use tower::ServiceExt;

    async fn test_state() -> AppState {
        let db: SqlitePool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(
                SqliteConnectOptions::new()
                    .in_memory(true)
                    .foreign_keys(true),
            )
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&db).await.unwrap();
        AppState {
            db,
            http: reqwest::Client::new(),
            submissions: Default::default(),
            cfg: Config {
                database_url: "sqlite::memory:".into(),
                host: "127.0.0.1".into(),
                port: 0,
                ai_base_url: None,
                ai_api_key: None,
                ai_model: None,
                telegram_bot_token: None,
                telegram_chat_id: None,
                admin_token: Some("x".repeat(32)),
                publish_mode: "manual".into(),
                poll_interval: Duration::from_secs(600),
            },
        }
    }

    #[tokio::test]
    async fn public_submissions_are_rate_limited_per_client() {
        let state = test_state().await;
        for index in 0..11 {
            let request = Request::builder()
                .method("POST")
                .uri("/api/submissions")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "url": format!("https://example.org/patch-{index}"),
                        "title": "Patch",
                        "body": format!("Release notes {index}")
                    })
                    .to_string(),
                ))
                .unwrap();
            let response = router(state.clone()).oneshot(request).await.unwrap();
            if index < 10 {
                assert_eq!(response.status(), StatusCode::CREATED);
            } else {
                assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
                assert_eq!(response.headers()[header::RETRY_AFTER], "3600");
            }
        }
    }

    #[test]
    fn forwarded_submission_ip_is_trusted_only_from_private_peers() {
        let mut trusted = Request::new(Body::empty());
        trusted.headers_mut().insert(
            X_FORWARDED_FOR,
            HeaderValue::from_static("203.0.113.10, 10.0.0.1"),
        );
        trusted.extensions_mut().insert(ConnectInfo(
            "10.0.0.2:8080".parse::<std::net::SocketAddr>().unwrap(),
        ));
        assert_eq!(
            submission_client_ip(&trusted),
            "203.0.113.10".parse::<std::net::IpAddr>().unwrap()
        );

        let mut untrusted = Request::new(Body::empty());
        untrusted
            .headers_mut()
            .insert(X_FORWARDED_FOR, HeaderValue::from_static("203.0.113.10"));
        untrusted.extensions_mut().insert(ConnectInfo(
            "198.51.100.8:8080".parse::<std::net::SocketAddr>().unwrap(),
        ));
        assert_eq!(
            submission_client_ip(&untrusted),
            "198.51.100.8".parse::<std::net::IpAddr>().unwrap()
        );
    }

    #[tokio::test]
    async fn approval_creates_patch_without_publishing() {
        let state = test_state().await;
        sqlx::query("INSERT INTO sources(id,name,kind,config_json,enabled) VALUES ('manual','手动投稿','manual','{}',0)")
            .execute(&state.db).await.unwrap();
        let source = SourceRow {
            id: "manual".into(),
            kind: "manual".into(),
            config: json!({}),
        };
        assert!(pipeline::process_item(
            &state,
            &source,
            IncomingItem {
                external_id: "entry-1".into(),
                url: "https://example.org/patch".into(),
                title: "Game patch v1".into(),
                content: "公开发布说明".into(),
            }
        )
        .await
        .unwrap());
        let review_id: String =
            sqlx::query_scalar("SELECT id FROM review_queue WHERE state='pending'")
                .fetch_one(&state.db)
                .await
                .unwrap();
        let request = Request::builder()
            .method("POST")
            .uri(format!("/api/review/{review_id}/approve"))
            .header(header::AUTHORIZATION, format!("Bearer {}", "x".repeat(32)))
            .body(Body::empty())
            .unwrap();
        let response = router(state.clone()).oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM patches")
                .fetch_one(&state.db)
                .await
                .unwrap(),
            1
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM publish_records")
                .fetch_one(&state.db)
                .await
                .unwrap(),
            0
        );
    }

    #[tokio::test]
    async fn history_import_is_idempotent_and_never_sends_messages() {
        let state = test_state().await;
        let export = json!({"messages":[{
            "id":42,"type":"message","date":"2024-01-02T03:04:05",
            "text":"ゲーム 翻訳パッチ\nhttps://example.org/release"
        }]});
        let first = crate::history::import_telegram_export(&state, "@example_channel", &export)
            .await
            .unwrap();
        assert_eq!((first.imported, first.skipped), (1, 0));
        let second = crate::history::import_telegram_export(&state, "@example_channel", &export)
            .await
            .unwrap();
        assert_eq!((second.imported, second.skipped), (0, 1));
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM patches")
                .fetch_one(&state.db)
                .await
                .unwrap(),
            1
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM publish_records")
                .fetch_one(&state.db)
                .await
                .unwrap(),
            1
        );
        let (is_imported, response_json): (i64, String) =
            sqlx::query_as("SELECT is_imported,response_json FROM publish_records LIMIT 1")
                .fetch_one(&state.db)
                .await
                .unwrap();
        let record: Value = serde_json::from_str(&response_json).unwrap();
        assert_eq!(is_imported, 1);
        assert_eq!(record["imported"], true);
        assert!(record.get("ok").is_none());
    }

    #[tokio::test]
    async fn publish_record_lookup_never_crosses_channels() {
        let state = test_state().await;
        sqlx::query("INSERT INTO patches(id,title,source_url) VALUES ('patch-1','补丁','https://example.org/patch')")
            .execute(&state.db)
            .await
            .unwrap();
        sqlx::query("INSERT INTO publish_records(id,patch_id,chat_id,message_id,response_json) VALUES ('pub-a','patch-1','@channel-a',41,'{}'),('pub-b','patch-1','@channel-b',42,'{}')")
            .execute(&state.db)
            .await
            .unwrap();

        let record = latest_publish_record(&state.db, "patch-1", "@channel-b")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(record.get::<i64, _>("message_id"), 42);
        assert!(latest_publish_record(&state.db, "patch-1", "@channel-c")
            .await
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn management_api_requires_bearer_token() {
        let state = test_state().await;
        let response = router(state)
            .oneshot(
                Request::builder()
                    .uri("/api/stats")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
        assert!(String::from_utf8_lossy(&bytes).contains("管理员令牌"));
    }

    #[tokio::test]
    async fn game_search_uses_fts_and_returns_aliases() {
        let state = test_state().await;
        sqlx::query(
            "INSERT INTO games(id,original_title,chinese_title,aliases_json) VALUES (?,?,?,?)",
        )
        .bind("g1")
        .bind("紅の軌跡")
        .bind("红之轨迹")
        .bind(json!(["Crimson Chronicle"]).to_string())
        .execute(&state.db)
        .await
        .unwrap();
        let response = router(state)
            .oneshot(
                Request::builder()
                    .uri("/api/games?q=crimson")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
        let result: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(result[0]["id"], "g1");
        assert_eq!(result[0]["aliases"][0], "Crimson Chronicle");
    }

    #[test]
    fn telegram_text_truncation_keeps_valid_link_and_limits() {
        let suffix = "\n\n<a href=\"https://example.org/release\">原始发布地址</a>";
        let body = "字".repeat(5000);

        let caption = telegram_limited_text(&body, suffix, TELEGRAM_CAPTION_LIMIT);
        assert!(caption.chars().count() <= TELEGRAM_CAPTION_LIMIT);
        assert!(caption.ends_with(suffix));
        assert!(!caption.contains("href=\"原始发布地址\""));

        let message = telegram_limited_text(&body, suffix, TELEGRAM_MESSAGE_LIMIT);
        assert!(message.chars().count() <= TELEGRAM_MESSAGE_LIMIT);
        assert!(message.ends_with(suffix));

        assert_eq!(
            telegram_limited_text("短文本", suffix, TELEGRAM_CAPTION_LIMIT),
            format!("短文本{suffix}")
        );
    }
}
