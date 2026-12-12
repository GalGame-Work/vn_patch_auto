// SPDX-License-Identifier: MPL-2.0
// License terms: https://www.mozilla.org/MPL/2.0/

//! Telegram Desktop 导出导入。
//!
//! 导入只写入证据、历史补丁项目/版本与“已发布”记录，用于去重与历史检索；
//! **绝不重新发送 Telegram 消息**。每条消息按外部 ID 幂等，重复导入只跳过。

use crate::{pipeline, state::AppState};
use serde_json::{json, Value};
use uuid::Uuid;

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
    let source_id = pipeline::ensure_source(
        state,
        Some(&format!("telegram-import-{}", handle.to_ascii_lowercase())),
        &format!("Telegram 历史记录 {channel}"),
        "telegram",
        &json!({"channel": channel, "import_only": true}),
        false,
    )
    .await?;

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
                pipeline::validate_public_link(url).is_ok()
                    && !url.starts_with(&format!("https://t.me/{handle}/"))
            })
            .unwrap_or_else(|| post_url.clone());
        let date = message
            .get("date")
            .and_then(Value::as_str)
            .filter(|date| !date.is_empty())
            .map(str::to_owned);
        let is_photo = message.get("photo").is_some()
            || message.get("media_type").and_then(Value::as_str) == Some("photo");

        let ingested = match pipeline::ingest_evidence(
            state,
            &source_id,
            &message_id.to_string(),
            &post_url,
            &title,
            &text,
        )
        .await
        {
            Ok(ingested) => ingested,
            Err(_) => {
                result.skipped += 1;
                continue;
            }
        };
        if !ingested.inserted {
            result.skipped += 1;
            continue;
        }

        let mut tx = state
            .db
            .begin()
            .await
            .map_err(|_| "开始导入事务失败".to_owned())?;
        let project_id = Uuid::new_v4().to_string();
        sqlx::query(
            "INSERT INTO patch_projects(id,canonical_name,status,summary) VALUES (?,?,'archived',?)",
        )
        .bind(&project_id)
        .bind(&title)
        .bind(nonempty(&text))
        .execute(&mut *tx)
        .await
        .map_err(|_| "创建历史补丁项目失败".to_owned())?;
        let version_id = Uuid::new_v4().to_string();
        let hash = pipeline::content_hash(&title, &text);
        sqlx::query(
            "INSERT INTO patch_versions(id,project_id,version,source_url,content_hash,evidence_id)
             VALUES (?,?,NULL,?,?,?)",
        )
        .bind(&version_id)
        .bind(&project_id)
        .bind(&source_url)
        .bind(&hash)
        .bind(&ingested.id)
        .execute(&mut *tx)
        .await
        .map_err(|_| "保存历史补丁版本失败".to_owned())?;
        let record = json!({"imported": true, "has_photo": is_photo});
        sqlx::query(
            "INSERT INTO telegram_publications(id,patch_version_id,chat_id,message_id,preview_text,state,response_json,published_at)
             VALUES (?,?,?,?,?,'published',?,COALESCE(?,strftime('%Y-%m-%dT%H:%M:%fZ','now')))",
        )
        .bind(Uuid::new_v4().to_string())
        .bind(&version_id)
        .bind(&channel)
        .bind(message_id)
        .bind(&title)
        .bind(record.to_string())
        .bind(date.as_deref())
        .execute(&mut *tx)
        .await
        .map_err(|_| "保存历史发布记录失败".to_owned())?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exported_text_and_links_are_extracted() {
        let message = json!({
            "text": [
                {"type": "link", "text": "https://example.org/patch"},
                "附言"
            ],
            "text_entities": [{"type": "link", "text": "https://example.org/patch"}]
        });
        let text = exported_text(message.get("text").unwrap());
        assert!(text.contains("https://example.org/patch"));
        assert!(text.contains("附言"));
        assert!(exported_links(&message)
            .iter()
            .any(|url| url == "https://example.org/patch"));
    }
}
