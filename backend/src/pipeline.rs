// SPDX-License-Identifier: MPL-2.0
// License terms: https://www.mozilla.org/MPL/2.0/

//! 来源摄取、证据持久化与 Agent 任务创建。
//!
//! 这里只做确定性工作：抓取条目、校验公开链接、计算哈希、去重、写证据与排队任务。
//! “这条证据是什么、该查哪些资料、如何归档”由 Agent 决定。

use crate::{
    agent::engine,
    models::{CreateTaskInput, SourceInput, SubmissionInput},
    net,
    providers::{self, IncomingItem, ProviderError, SourceRow},
    state::AppState,
};
use chrono::Utc;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::Row;
use url::Url;
use uuid::Uuid;

const MAX_TITLE: usize = 1_000;
const MAX_BODY: usize = 200_000;
const MAX_TASKS_PER_POLL: usize = 20;

#[derive(Debug, Clone)]
pub struct Ingested {
    pub id: String,
    pub inserted: bool,
    pub revision: i64,
    pub duplicate_of: Option<String>,
}

#[derive(Debug, Clone)]
pub struct CreatedTask {
    pub id: String,
    pub evidence_id: Option<String>,
    pub goal: String,
    pub runtime: String,
}

pub fn validate_public_link(value: &str) -> Result<Url, String> {
    net::validate_public_link(value)?;
    Url::parse(value).map_err(|_| "链接格式无效".to_owned())
}

pub fn content_hash(title: &str, content: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(title.trim().as_bytes());
    hasher.update(b"\n");
    hasher.update(content.as_bytes());
    format!("{:x}", hasher.finalize())
}

pub async fn ensure_source(
    state: &AppState,
    id: Option<&str>,
    name: &str,
    kind: &str,
    config: &Value,
    enabled: bool,
) -> Result<String, String> {
    if !matches!(
        kind,
        "github_releases" | "rss" | "atom" | "manual" | "community" | "website" | "telegram"
    ) {
        return Err("不支持的数据源类型".into());
    }
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 120 || config.to_string().len() > 8_192 {
        return Err("数据源名称或配置长度无效".into());
    }
    let mut tx = state
        .db
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(db_error)?;
    if let Some(existing) =
        sqlx::query_scalar::<_, String>("SELECT id FROM sources WHERE name=? AND kind=? LIMIT 1")
            .bind(name)
            .bind(kind)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|_| "查询数据源失败".to_owned())?
    {
        return Ok(existing);
    }
    let id = id
        .map(str::to_owned)
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    sqlx::query("INSERT INTO sources(id,name,kind,config_json,enabled) VALUES (?,?,?,?,?)")
        .bind(&id)
        .bind(name)
        .bind(kind)
        .bind(config.to_string())
        .bind(if enabled { 1_i64 } else { 0_i64 })
        .execute(&mut *tx)
        .await
        .map_err(|_| "保存数据源失败".to_owned())?;
    tx.commit().await.map_err(db_error)?;
    Ok(id)
}

pub async fn add_source(state: &AppState, input: SourceInput) -> Result<String, String> {
    match input.kind.as_str() {
        "github_releases" => {
            let repo = input
                .config
                .get("repo")
                .and_then(Value::as_str)
                .unwrap_or("");
            let parts: Vec<_> = repo.split('/').collect();
            if parts.len() != 2
                || parts.iter().any(|part| {
                    part.is_empty()
                        || !part
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
                })
            {
                return Err("GitHub 配置需要 repo: owner/repo".into());
            }
        }
        "rss" | "atom" => {
            let url = input
                .config
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or("");
            let parsed = validate_public_link(url)?;
            if parsed.scheme() != "https" {
                return Err("RSS/Atom 地址必须使用 HTTPS".into());
            }
        }
        _ => {}
    }
    ensure_source(
        state,
        None,
        &input.name,
        &input.kind,
        &input.config,
        input.enabled,
    )
    .await
}

/// 写入一条证据。相同来源与外部 ID 只在内容变化时追加修订。
#[cfg(test)]
pub async fn ingest_evidence(
    state: &AppState,
    source_id: &str,
    external_id: &str,
    url: &str,
    title: &str,
    content: &str,
) -> Result<Ingested, String> {
    let mut tx = state
        .db
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(db_error)?;
    let result = ingest_tx(&mut tx, source_id, external_id, url, title, content).await?;
    tx.commit().await.map_err(db_error)?;
    Ok(result)
}

fn db_error(error: sqlx::Error) -> String {
    tracing::error!(%error,"证据或任务事务失败");
    "证据或任务事务失败".into()
}

pub async fn ingest_tx(
    tx: &mut sqlx::SqliteConnection,
    source_id: &str,
    external_id: &str,
    url: &str,
    title: &str,
    content: &str,
) -> Result<Ingested, String> {
    validate_public_link(url)?;
    let title = title.trim();
    if title.is_empty() || title.chars().count() > MAX_TITLE || content.len() > MAX_BODY {
        return Err("标题或正文超出允许范围".into());
    }
    if external_id.trim().is_empty() || external_id.len() > 512 {
        return Err("来源外部 ID 无效".into());
    }
    let hash = content_hash(title, content);

    let prior=sqlx::query("SELECT id,content_hash,revision,url,duplicate_of FROM evidence WHERE source_id=? AND external_id=?").bind(source_id).bind(external_id).fetch_optional(&mut *tx).await.map_err(db_error)?;
    let (id, revision) = if let Some(row) = prior {
        let revision: i64 = row.get("revision");
        let id: String = row.get("id");
        if row.get::<&str, _>("content_hash") == hash && row.get::<&str, _>("url") == url {
            return Ok(Ingested {
                id,
                revision,
                inserted: false,
                duplicate_of: row.get("duplicate_of"),
            });
        }
        (id, revision + 1)
    } else {
        (Uuid::new_v4().to_string(), 1)
    };
    let duplicate_of: Option<String> = sqlx::query_scalar(
        "SELECT id FROM evidence WHERE id<>? AND content_hash=? ORDER BY fetched_at,id LIMIT 1",
    )
    .bind(&id)
    .bind(&hash)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;
    sqlx::query("INSERT INTO evidence(id,source_id,external_id,url,title,content,content_hash,duplicate_of,revision) VALUES (?,?,?,?,?,?,?,?,?) ON CONFLICT(id) DO UPDATE SET url=excluded.url,title=excluded.title,content=excluded.content,content_hash=excluded.content_hash,duplicate_of=excluded.duplicate_of,revision=excluded.revision,fetched_at=excluded.fetched_at")
        .bind(&id).bind(source_id).bind(external_id).bind(url).bind(title).bind(content).bind(&hash).bind(&duplicate_of).bind(revision).execute(&mut *tx).await.map_err(db_error)?;
    sqlx::query("INSERT INTO evidence_revisions(id,evidence_id,revision,title,content,content_hash,url) VALUES (?,?,?,?,?,?,?)")
        .bind(Uuid::new_v4().to_string()).bind(&id).bind(revision).bind(title).bind(content).bind(hash).bind(url).execute(&mut *tx).await.map_err(db_error)?;
    Ok(Ingested {
        id,
        revision,
        inserted: true,
        duplicate_of,
    })
}

#[allow(clippy::too_many_arguments)]
#[cfg(test)]
pub async fn insert_task(
    state: &AppState,
    kind: &str,
    goal: &str,
    trigger: &str,
    input: Value,
    instructions: &str,
    runtime: Option<&str>,
    model: Option<&str>,
) -> Result<String, String> {
    let mut tx = state
        .db
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(db_error)?;
    let id = insert_task_tx(
        state,
        &mut tx,
        kind,
        goal,
        trigger,
        input,
        instructions,
        runtime,
        model,
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    Ok(id)
}

#[allow(clippy::too_many_arguments)]
async fn insert_task_tx(
    state: &AppState,
    tx: &mut sqlx::SqliteConnection,
    kind: &str,
    goal: &str,
    trigger: &str,
    mut input: Value,
    instructions: &str,
    runtime: Option<&str>,
    model: Option<&str>,
) -> Result<String, String> {
    let kind = kind.trim();
    let goal = goal.trim();
    if kind.is_empty() || kind.chars().count() > 60 {
        return Err("任务类型无效".into());
    }
    if goal.is_empty() || goal.chars().count() > 4_000 {
        return Err("任务目标不能为空且不能超过 4000 字符".into());
    }
    if instructions.chars().count() > 4_000 {
        return Err("任务指令不能超过 4000 字符".into());
    }
    if input.to_string().len() > 64 * 1024 {
        return Err("任务输入过大".into());
    }
    let runtime = runtime
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| state.cfg.agent.runtime.as_str())
        .to_owned();
    if !matches!(runtime.as_str(), "native" | "opencode") {
        return Err("运行时必须是 native 或 opencode".into());
    }
    let trigger = match trigger {
        "schedule" | "event" | "submission" | "resume" => trigger,
        _ => "manual",
    };
    if let Some(id) = input["evidence_id"].as_str() {
        let revision: i64 = sqlx::query_scalar("SELECT revision FROM evidence WHERE id=?")
            .bind(id)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?;
        input["revision"] = json!(revision);
    }
    let model = model.map(str::trim).filter(|value| !value.is_empty());
    let key = crate::tools::sha256_hex(
        json!([
            kind,
            goal,
            trigger,
            input,
            instructions.trim(),
            runtime,
            model
        ])
        .to_string()
        .as_bytes(),
    );
    if let Some(id) = sqlx::query_scalar("SELECT id FROM agent_tasks WHERE dedup_key=?")
        .bind(&key)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?
    {
        return Ok(id);
    }
    let id = Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO agent_tasks(id,kind,goal,trigger,state,runtime,model,input_json,instructions,dedup_key)
         VALUES (?,?,?,?,'queued',?,?,?,?,?)",
    )
    .bind(&id)
    .bind(kind)
    .bind(goal)
    .bind(trigger)
    .bind(&runtime)
    .bind(model)
    .bind(input.to_string())
    .bind(instructions.trim()).bind(key)
    .execute(&mut *tx)
    .await
    .map_err(|_| "创建任务失败".to_owned())?;
    crate::agent::journal::append_event(
        &mut *tx,
        &id,
        "task",
        &json!({"event":"created","kind":kind,"trigger":trigger,"runtime":runtime}),
    )
    .await
    .map_err(db_error)?;
    Ok(id)
}

pub async fn create_task(state: &AppState, input: CreateTaskInput) -> Result<CreatedTask, String> {
    let manual_source = ensure_source(
        state,
        Some("community-submissions"),
        "社区投稿",
        "community",
        &json!({}),
        false,
    )
    .await?;

    let mut payload = json!({});
    let anchor = input
        .evidence_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if anchor.is_none() {
        if let Some(source) = input.source.clone() {
            payload["source_id"] = json!(add_source(state, source).await?);
        }
    }
    let mut tx = state
        .db
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(db_error)?;
    let evidence_id = if let Some(evidence_id) = anchor {
        let exists: Option<String> = sqlx::query_scalar("SELECT id FROM evidence WHERE id=?")
            .bind(evidence_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|_| "查询证据失败".to_owned())?;
        if exists.is_none() {
            return Err("指定的证据不存在".into());
        }
        Some(evidence_id.to_owned())
    } else if input.source.is_some() {
        None
    } else if let Some(url) = input
        .url
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        let parsed = validate_public_link(url)?;
        let title = input
            .title
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| parsed.host_str().unwrap_or("社区投稿").to_owned());
        let ingested = ingest_tx(
            &mut tx,
            &manual_source,
            &format!("task:{url}"),
            url,
            &title,
            &input.body,
        )
        .await?;
        payload["url"] = json!(url);
        payload["title"] = json!(title);
        Some(ingested.id)
    } else {
        return Err("需要 evidence_id、source 或 url 之一".into());
    };

    if let Some(evidence_id) = &evidence_id {
        payload["evidence_id"] = json!(evidence_id);
    }
    if input.context.is_object() {
        if let Some(map) = payload.as_object_mut() {
            if let Some(context) = input.context.as_object() {
                for (key, value) in context {
                    if !matches!(
                        key.as_str(),
                        "revision" | "source_id" | "evidence_id" | "url" | "title"
                    ) {
                        map.insert(key.clone(), value.clone());
                    }
                }
            }
        }
    }
    let goal = input
        .goal
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            input
                .title
                .as_deref()
                .filter(|value| !value.trim().is_empty())
                .map(|title| format!("处理补丁来源：{}", title.trim()))
                .unwrap_or_else(|| "把来源记录整理为可审核的汉化补丁归档方案".into())
        });
    let id = insert_task_tx(
        state,
        &mut tx,
        &input.kind,
        &goal,
        "manual",
        payload,
        &input.instructions,
        input.runtime.as_deref(),
        input.model.as_deref(),
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    let task = CreatedTask {
        id: id.clone(),
        evidence_id,
        goal,
        runtime: input
            .runtime
            .unwrap_or_else(|| state.cfg.agent.runtime.as_str().to_owned()),
    };
    engine::spawn(state.clone(), id);
    Ok(task)
}

pub async fn process_submission(state: &AppState, input: SubmissionInput) -> Result<Value, String> {
    let url = validate_public_link(input.url.trim())?;
    let title = if input.title.trim().is_empty() {
        url.host_str().unwrap_or("社区投稿").to_owned()
    } else {
        input.title.trim().to_owned()
    };
    let source_id = ensure_source(
        state,
        Some("community-submissions"),
        "社区投稿",
        "community",
        &json!({}),
        false,
    )
    .await?;
    let mut tx = state
        .db
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(db_error)?;
    let ingested = ingest_tx(
        &mut tx,
        &source_id,
        &format!("submission:{}", url.as_str()),
        url.as_str(),
        &title,
        &input.body,
    )
    .await?;
    if !ingested.inserted {
        return Ok(json!({
            "accepted": true,
            "queued": false,
            "duplicate": ingested.duplicate_of.is_some(),
            "evidence_id": ingested.id,
        }));
    }
    let task_id = insert_task_tx(
        state,
        &mut tx,
        "ingest_source",
        &format!("处理社区投稿：{title}"),
        "submission",
        json!({"evidence_id": ingested.id, "url": url.as_str(), "title": title}),
        "",
        None,
        None,
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    engine::spawn(state.clone(), task_id.clone());
    Ok(json!({
        "accepted": true,
        "queued": true,
        "task_id": task_id,
        "evidence_id": ingested.id,
        "duplicate": ingested.duplicate_of.is_some(),
    }))
}

pub async fn poll_source(state: &AppState, source_id: &str) -> Result<usize, String> {
    let row = sqlx::query("SELECT id,kind,config_json,enabled FROM sources WHERE id=?")
        .bind(source_id)
        .fetch_optional(&state.db)
        .await
        .map_err(|_| "读取数据源失败".to_owned())?
        .ok_or_else(|| "数据源不存在".to_owned())?;
    if row.get::<i64, _>("enabled") != 1 {
        return Ok(0);
    }
    let source = SourceRow {
        id: row.get("id"),
        kind: row.get("kind"),
        config: serde_json::from_str(row.get::<&str, _>("config_json")).unwrap_or(Value::Null),
    };
    let fetched = fetch_with_retries(&source, &state.http, state.cfg.github_token.as_deref()).await;
    let result = match fetched {
        Ok(items) => {
            let mut queued = 0usize;
            for item in items {
                if queued >= MAX_TASKS_PER_POLL {
                    break;
                }
                match process_source_item(state, &source, item).await {
                    Ok(true) => queued += 1,
                    Ok(false) => {}
                    Err(error) => {
                        tracing::warn!(source_id = %source_id, "单条来源记录处理失败：{error}")
                    }
                }
            }
            sqlx::query("UPDATE sources SET last_checked_at=?,last_error=NULL WHERE id=?")
                .bind(Utc::now().to_rfc3339())
                .bind(source_id)
                .execute(&state.db)
                .await
                .map_err(db_error)?;
            Ok(queued)
        }
        Err(error) => {
            let safe_message = match error {
                ProviderError::InvalidConfig(_) => "数据源配置无效",
                ProviderError::Request(_) => "数据源请求失败",
                ProviderError::Parse(_) => "数据源响应无效",
                ProviderError::Unsupported => "该数据源类型尚不支持采集",
            };
            sqlx::query("UPDATE sources SET last_checked_at=?,last_error=? WHERE id=?")
                .bind(Utc::now().to_rfc3339())
                .bind(safe_message)
                .bind(source_id)
                .execute(&state.db)
                .await
                .map_err(db_error)?;
            Err(safe_message.to_owned())
        }
    };
    result
}

async fn process_source_item(
    state: &AppState,
    source: &SourceRow,
    item: IncomingItem,
) -> Result<bool, String> {
    let mut tx = state
        .db
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(db_error)?;
    let ingested = ingest_tx(
        &mut tx,
        &source.id,
        &item.external_id,
        &item.url,
        &item.title,
        &item.content,
    )
    .await?;
    if !ingested.inserted || (ingested.revision == 1 && ingested.duplicate_of.is_some()) {
        tx.commit().await.map_err(db_error)?;
        return Ok(false);
    }
    let task_id = insert_task_tx(
        state,
        &mut tx,
        "ingest_source",
        &format!("处理来自数据源的新来源记录：{}", item.title.trim()),
        "schedule",
        json!({
            "evidence_id": ingested.id,
            "source_id": source.id,
            "url": item.url,
            "title": item.title,
        }),
        "",
        None,
        None,
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    engine::spawn(state.clone(), task_id);
    Ok(true)
}

async fn fetch_with_retries(
    source: &SourceRow,
    http: &reqwest::Client,
    github_token: Option<&str>,
) -> Result<Vec<IncomingItem>, ProviderError> {
    for attempt in 0..3 {
        match providers::fetch_source(source, http, github_token).await {
            Err(ProviderError::Request(_)) if attempt < 2 => {
                tokio::time::sleep(std::time::Duration::from_millis(500 * (1 << attempt))).await;
            }
            result => return result,
        }
    }
    unreachable!("每轮抓取都会返回结果")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn concurrent_poll_queues_each_revision_once() {
        let env = crate::state::test_support::env(None).await;
        let state = &env.state;
        let id = ensure_source(state, None, "feed", "rss", &json!({}), true)
            .await
            .unwrap();
        let source = SourceRow {
            id,
            kind: "rss".into(),
            config: json!({}),
        };
        for text in ["初版", "修订"] {
            let item = IncomingItem {
                external_id: "one".into(),
                url: "https://example.org/p".into(),
                title: "补丁".into(),
                content: text.into(),
            };
            let (a, b) = tokio::join!(
                process_source_item(state, &source, item.clone()),
                process_source_item(state, &source, item)
            );
            assert_ne!(a.unwrap(), b.unwrap());
        }
        let tasks = sqlx::query_scalar::<_, String>(
            "SELECT id FROM agent_tasks ORDER BY json_extract(input_json,'$.revision')",
        )
        .fetch_all(&state.db)
        .await
        .unwrap();
        assert_eq!(tasks.len(), 2);
        for (id, text) in tasks.iter().zip(["初版", "修订"]) {
            assert!(crate::agent::prompt::build(state, id)
                .await
                .unwrap()
                .user
                .contains(text));
        }
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM evidence_revisions")
                .fetch_one(&state.db)
                .await
                .unwrap(),
            2
        );
    }

    #[test]
    fn public_links_reject_private_hosts() {
        for url in [
            "http://127.0.0.1/admin",
            "http://192.168.1.1/",
            "http://[::1]/",
            "http://printer.local/",
            "http://service.home.arpa/",
        ] {
            assert!(validate_public_link(url).is_err(), "accepted {url}");
        }
        assert!(validate_public_link("https://example.org/release").is_ok());
    }

    #[test]
    fn content_hash_is_stable_and_title_sensitive() {
        assert_eq!(content_hash("标题", "正文"), content_hash(" 标题 ", "正文"));
        assert_ne!(content_hash("标题", "正文"), content_hash("标题", "正文2"));
    }
}
