// SPDX-License-Identifier: MPL-2.0
// License terms: https://www.mozilla.org/MPL/2.0/

use crate::{
    ai,
    models::Extraction,
    providers::{self, IncomingItem, SourceRow},
    state::AppState,
};
use chrono::Utc;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::Row;
use url::Url;
use uuid::Uuid;

pub async fn poll_source(state: &AppState, source_id: &str) -> Result<usize, String> {
    let run_id = Uuid::new_v4().to_string();
    let source_row = sqlx::query("SELECT id, kind, config_json, enabled FROM sources WHERE id = ?")
        .bind(source_id)
        .fetch_optional(&state.db)
        .await
        .map_err(|_| "读取数据源失败".to_owned())?;
    let Some(source_row) = source_row else {
        return Err("数据源不存在".into());
    };
    if !source_row.get::<i64, _>("enabled").eq(&1) {
        return Ok(0);
    }
    let source = SourceRow {
        id: source_row.get("id"),
        kind: source_row.get("kind"),
        config: serde_json::from_str(source_row.get::<&str, _>("config_json"))
            .unwrap_or(Value::Null),
    };
    let _ = sqlx::query("INSERT INTO job_runs(id, job_type, source_id, state) VALUES (?, 'source_poll', ?, 'running')")
        .bind(&run_id).bind(source_id).execute(&state.db).await;
    let fetched = fetch_with_retries(&source, &state.http).await;
    let result = match fetched {
        Ok(items) => {
            let mut inserted = 0;
            for item in items {
                match process_item(state, &source, item).await {
                    Ok(new_item) => inserted += usize::from(new_item),
                    Err(err) => {
                        tracing::warn!(source_id = %source_id, "单条来源记录处理失败：{}", err)
                    }
                }
            }
            let _ = sqlx::query(
                "UPDATE sources SET last_checked_at = ?, last_error = NULL WHERE id = ?",
            )
            .bind(Utc::now().to_rfc3339())
            .bind(source_id)
            .execute(&state.db)
            .await;
            let _ = sqlx::query(
                "UPDATE job_runs SET state='succeeded', finished_at=?, detail=? WHERE id=?",
            )
            .bind(Utc::now().to_rfc3339())
            .bind(format!("新增或去重处理 {inserted} 条记录"))
            .bind(&run_id)
            .execute(&state.db)
            .await;
            Ok(inserted)
        }
        Err(err) => {
            // reqwest 错误的 Display 可能包含完整 URL 和查询令牌，只记录固定错误类别。
            let safe_message = match err {
                providers::ProviderError::InvalidConfig(_) => "数据源配置无效".to_owned(),
                providers::ProviderError::Request(_) => "数据源请求失败".to_owned(),
                providers::ProviderError::Parse(_) => "数据源响应无效".to_owned(),
                providers::ProviderError::Unsupported => "该数据源类型尚不支持采集".to_owned(),
            };
            let _ =
                sqlx::query("UPDATE sources SET last_checked_at = ?, last_error = ? WHERE id = ?")
                    .bind(Utc::now().to_rfc3339())
                    .bind(&safe_message)
                    .bind(source_id)
                    .execute(&state.db)
                    .await;
            let _ = sqlx::query(
                "UPDATE job_runs SET state='failed', finished_at=?, detail=? WHERE id=?",
            )
            .bind(Utc::now().to_rfc3339())
            .bind(&safe_message)
            .bind(&run_id)
            .execute(&state.db)
            .await;
            Err(safe_message)
        }
    };
    result
}

async fn fetch_with_retries(
    source: &SourceRow,
    http: &reqwest::Client,
) -> Result<Vec<IncomingItem>, providers::ProviderError> {
    for attempt in 0..3 {
        match providers::fetch_source(source, http).await {
            Err(providers::ProviderError::Request(_)) if attempt < 2 => {
                let delay_ms = 500_u64 * (1 << attempt);
                tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
            }
            result => return result,
        }
    }
    unreachable!("每轮抓取都会返回结果")
}

pub async fn process_item(
    state: &AppState,
    source: &SourceRow,
    item: IncomingItem,
) -> Result<bool, String> {
    validate_public_link(&item.url)?;
    if item.title.trim().is_empty() || item.title.len() > 1000 || item.content.len() > 200_000 {
        return Err("标题或正文超出允许范围".into());
    }
    let mut hasher = Sha256::new();
    hasher.update(item.title.trim().as_bytes());
    hasher.update(b"\n");
    hasher.update(item.content.as_bytes());
    let content_hash = format!("{:x}", hasher.finalize());
    if sqlx::query("SELECT id FROM raw_items WHERE source_id = ? AND external_id = ?")
        .bind(&source.id)
        .bind(&item.external_id)
        .fetch_optional(&state.db)
        .await
        .map_err(|_| "检查重复记录失败".to_owned())?
        .is_some()
    {
        return Ok(false);
    }
    let duplicate = sqlx::query(
        "SELECT id FROM raw_items WHERE content_hash = ? OR url = ? ORDER BY fetched_at LIMIT 1",
    )
    .bind(&content_hash)
    .bind(&item.url)
    .fetch_optional(&state.db)
    .await
    .map_err(|_| "检查重复内容失败".to_owned())?;
    let raw_id = Uuid::new_v4().to_string();
    let duplicate_of: Option<String> = duplicate.map(|row| row.get("id"));
    sqlx::query("INSERT INTO raw_items(id, source_id, external_id, url, title, content, content_hash, duplicate_of) VALUES (?, ?, ?, ?, ?, ?, ?, ?)")
        .bind(&raw_id).bind(&source.id).bind(&item.external_id).bind(&item.url).bind(item.title.trim()).bind(&item.content).bind(&content_hash).bind(&duplicate_of)
        .execute(&state.db).await.map_err(|_| "保存来源记录失败".to_owned())?;
    if let Some(original_id) = duplicate_of {
        let approved = sqlx::query(
            "SELECT patch_id FROM review_queue WHERE raw_item_id = ? AND state = 'approved'",
        )
        .bind(original_id)
        .fetch_optional(&state.db)
        .await
        .map_err(|_| "关联重复来源失败".to_owned())?;
        if let Some(row) = approved {
            let patch_id: Option<String> = row.get("patch_id");
            if let Some(patch_id) = patch_id {
                let _ = sqlx::query("INSERT OR IGNORE INTO patch_sources(patch_id, source_id, raw_item_id) VALUES (?, ?, ?)")
                    .bind(patch_id).bind(&source.id).bind(&raw_id).execute(&state.db).await;
            }
        }
        return Ok(false);
    }

    let (extraction, error) = match ai::extract(
        &state.http,
        &state.cfg,
        &item.title,
        &item.content,
        &item.url,
    )
    .await
    {
        Ok(Some(data)) => (
            serde_json::to_value(&data).unwrap_or_else(|_| json!({})),
            None,
        ),
        Ok(None) => (
            json!({}),
            Some("AI 未配置，需人工填写结构化信息".to_owned()),
        ),
        Err(_) => (
            json!({}),
            Some("AI 请求失败或响应不符合 JSON Schema，需人工审核".to_owned()),
        ),
    };
    let confidence = extraction
        .get("confidence")
        .and_then(Value::as_f64)
        .unwrap_or(0.0)
        .clamp(0.0, 1.0);
    let review_id = Uuid::new_v4().to_string();
    sqlx::query("INSERT INTO review_queue(id, raw_item_id, extraction_json, confidence, error) VALUES (?, ?, ?, ?, ?)")
        .bind(&review_id).bind(raw_id).bind(extraction.to_string()).bind(confidence).bind(error)
        .execute(&state.db).await.map_err(|_| "创建审核记录失败".to_owned())?;
    let trusted_source = matches!(source.kind.as_str(), "github_releases" | "rss" | "atom");
    if state.cfg.publish_mode == "automatic"
        && trusted_source
        && confidence >= 0.90
        && crate::routes::auto_approve_review(state.clone(), review_id)
            .await
            .is_err()
    {
        tracing::warn!(source_id = %source.id, "自动审核已处理或 Telegram 发布需要人工重试");
    }
    Ok(true)
}

pub fn validate_public_link(value: &str) -> Result<Url, String> {
    let url = Url::parse(value).map_err(|_| "链接格式无效".to_owned())?;
    if !matches!(url.scheme(), "https" | "http")
        || url.host_str().is_none()
        || !url.username().is_empty()
    {
        return Err("仅接受不含凭据的 HTTP 或 HTTPS 链接".into());
    }
    let authority = url
        .as_str()
        .split_once("://")
        .map(|(_, rest)| rest.split('/').next().unwrap_or(""))
        .unwrap_or("");
    if authority.contains('@') {
        return Err("链接不得包含登录凭据".into());
    }
    let host = url
        .host_str()
        .unwrap_or_default()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    let local_name = host == "localhost"
        || host.ends_with(".localhost")
        || host.ends_with(".local")
        || host == "home.arpa"
        || host.ends_with(".home.arpa");
    let private_address = host
        .parse::<std::net::IpAddr>()
        .is_ok_and(|ip| !providers::is_public_ip(ip));
    if local_name || private_address {
        return Err("链接必须指向公开主机".into());
    }
    Ok(url)
}

pub fn extraction_from_value(value: Value) -> Option<Extraction> {
    serde_json::from_value(value).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
