// SPDX-License-Identifier: MPL-2.0
// License terms: https://www.mozilla.org/MPL/2.0/

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{pipeline::validate_public_link, state::AppState};

pub struct ImportResult {
    pub imported: usize,
    pub skipped: usize,
}

pub async fn import_telegram_export(
    state: &AppState,
    channel: &str,
    export: &Value,
) -> Result<ImportResult, String> {
    let handle = channel.trim().trim_start_matches('@');
    if !(5..=32).contains(&handle.len())
        || !handle
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return Err("频道必须填写公开用户名，例如 @example_channel".into());
    }
    let messages = export
        .get("messages")
        .and_then(Value::as_array)
        .ok_or("导出 JSON 中缺少 messages 数组")?;
    if messages.len() > 5_000 {
        return Err("单次最多导入 5000 条消息".into());
    }
    let channel = format!("@{handle}");
    let source_id = format!("telegram-import-{}", handle.to_ascii_lowercase());
    sqlx::query("INSERT OR IGNORE INTO sources(id,name,kind,config_json,enabled) VALUES (?,?, 'telegram', ?, 0)")
        .bind(&source_id).bind(format!("Telegram 历史记录 {channel}"))
        .bind(json!({"channel":channel,"import_only":true}).to_string())
        .execute(&state.db).await.map_err(|_| "创建历史来源失败".to_owned())?;

    let mut result = ImportResult {
        imported: 0,
        skipped: 0,
    };
    for message in messages {
        if message
            .get("type")
            .and_then(Value::as_str)
            .is_some_and(|kind| kind != "message")
        {
            result.skipped += 1;
            continue;
        }
        let Some(message_id) = message
            .get("id")
            .and_then(Value::as_i64)
            .filter(|id| *id > 0)
        else {
            result.skipped += 1;
            continue;
        };
        let text = exported_text(message.get("text").unwrap_or(&Value::Null));
        let title = first_line(&text).unwrap_or_else(|| format!("Telegram 历史消息 #{message_id}"));
        let post_url = format!("https://t.me/{handle}/{message_id}");
        let source_url = exported_links(message)
            .into_iter()
            .find(|url| {
                validate_public_link(url).is_ok()
                    && !url.starts_with(&format!("https://t.me/{handle}/"))
            })
            .unwrap_or_else(|| post_url.clone());
        let mut hasher = Sha256::new();
        hasher.update(title.as_bytes());
        hasher.update(b"\n");
        hasher.update(text.as_bytes());
        let content_hash = format!("{:x}", hasher.finalize());
        let raw_id = Uuid::new_v4().to_string();
        let date = message
            .get("date")
            .and_then(Value::as_str)
            .filter(|date| !date.is_empty());
        let is_photo = message.get("photo").is_some()
            || message.get("media_type").and_then(Value::as_str) == Some("photo");

        let mut tx = state
            .db
            .begin()
            .await
            .map_err(|_| "开始导入事务失败".to_owned())?;
        let existing_raw =
            sqlx::query("SELECT id FROM raw_items WHERE source_id=? AND external_id=?")
                .bind(&source_id)
                .bind(message_id.to_string())
                .fetch_optional(&mut *tx)
                .await
                .map_err(|_| "检查重复历史消息失败".to_owned())?;
        if existing_raw.is_some() {
            result.skipped += 1;
            tx.rollback().await.ok();
            continue;
        }
        sqlx::query("INSERT INTO raw_items(id,source_id,external_id,url,title,content,content_hash) VALUES (?,?,?,?,?,?,?)")
            .bind(&raw_id).bind(&source_id).bind(message_id.to_string()).bind(&post_url).bind(&title).bind(&text).bind(&content_hash)
            .execute(&mut *tx).await.map_err(|_| "保存历史消息失败".to_owned())?;
        let existing_patch: Option<String> =
            sqlx::query_scalar("SELECT id FROM patches WHERE source_url=?")
                .bind(&source_url)
                .fetch_optional(&mut *tx)
                .await
                .map_err(|_| "检查已有补丁失败".to_owned())?;
        let patch_id = existing_patch.unwrap_or_else(|| Uuid::new_v4().to_string());
        if sqlx::query("SELECT 1 FROM patches WHERE id=?")
            .bind(&patch_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|_| "检查已有补丁失败".to_owned())?
            .is_some()
        {
            sqlx::query("UPDATE patches SET title=?,summary=COALESCE(?,summary),status='published',published_at=COALESCE(?,published_at),updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?")
                .bind(&title).bind(nonempty(&text)).bind(date).bind(&patch_id).execute(&mut *tx).await
                .map_err(|_| "更新历史补丁失败".to_owned())?;
        } else {
            sqlx::query("INSERT INTO patches(id,title,summary,source_url,status,published_at) VALUES (?,?,?,?,'published',COALESCE(?,strftime('%Y-%m-%dT%H:%M:%fZ','now')))")
                .bind(&patch_id).bind(&title).bind(nonempty(&text)).bind(&source_url).bind(date)
                .execute(&mut *tx).await.map_err(|_| "创建历史补丁失败".to_owned())?;
        }
        sqlx::query("INSERT OR IGNORE INTO patch_versions(id,patch_id,source_url,content_hash,raw_item_id) VALUES (?,?,?,?,?)")
            .bind(Uuid::new_v4().to_string()).bind(&patch_id).bind(&source_url).bind(&content_hash).bind(&raw_id)
            .execute(&mut *tx).await.map_err(|_| "保存历史版本失败".to_owned())?;
        sqlx::query(
            "INSERT OR IGNORE INTO patch_sources(patch_id,source_id,raw_item_id) VALUES (?,?,?)",
        )
        .bind(&patch_id)
        .bind(&source_id)
        .bind(&raw_id)
        .execute(&mut *tx)
        .await
        .map_err(|_| "关联历史来源失败".to_owned())?;
        let record = json!({"imported":true,"has_photo":is_photo});
        sqlx::query("INSERT INTO publish_records(id,patch_id,chat_id,message_id,response_json,is_imported,published_at) VALUES (?,?,?,?,?,1,COALESCE(?,strftime('%Y-%m-%dT%H:%M:%fZ','now')))")
            .bind(Uuid::new_v4().to_string()).bind(&patch_id).bind(&channel).bind(message_id).bind(record.to_string()).bind(date)
            .execute(&mut *tx).await.map_err(|_| "保存历史频道关联失败".to_owned())?;
        tx.commit()
            .await
            .map_err(|_| "提交历史导入事务失败".to_owned())?;
        result.imported += 1;
    }
    Ok(result)
}

fn exported_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| match part {
                Value::String(text) => Some(text.clone()),
                Value::Object(object) => object
                    .get("text")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                _ => None,
            })
            .collect(),
        _ => String::new(),
    }
}

fn first_line(text: &str) -> Option<String> {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(|line| {
            let plain = line
                .chars()
                .filter(|c| *c != '<' && *c != '>')
                .collect::<String>();
            plain.chars().take(240).collect::<String>()
        })
}

fn exported_links(message: &Value) -> Vec<String> {
    let mut candidates = Vec::new();
    if let Some(entities) = message.get("text_entities").and_then(Value::as_array) {
        for entity in entities {
            if let Some(href) = entity.get("href").and_then(Value::as_str) {
                candidates.push(href.to_owned());
            }
            if let Some(text) = entity.get("text").and_then(Value::as_str) {
                candidates.push(text.to_owned());
            }
        }
    }
    if let Some(text) = message.get("text") {
        let text = exported_text(text);
        candidates.extend(text.split_whitespace().map(|value| {
            value
                .trim_matches(|c: char| {
                    matches!(c, '(' | ')' | '[' | ']' | '{' | '}' | ',' | '.' | ';')
                })
                .to_owned()
        }));
    }
    candidates
        .into_iter()
        .filter(|value| value.starts_with("https://") || value.starts_with("http://"))
        .collect()
}

fn nonempty(text: &str) -> Option<&str> {
    (!text.trim().is_empty()).then_some(text)
}
