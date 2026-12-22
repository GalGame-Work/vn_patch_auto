// SPDX-License-Identifier: MPL-2.0
// License terms: https://www.mozilla.org/MPL/2.0/

//! Telegram Desktop 导出导入。
//!
//! 仅保存证据与历史消息。候选是动态查询，人工决定按消息版本追加。
pub mod links;

use crate::{pipeline, state::AppState};
use serde_json::{json, Value};
use std::sync::LazyLock;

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
    let handle = handle.to_ascii_lowercase();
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
    let db_error = |e: sqlx::Error| {
        tracing::error!(%e,"Telegram 导入失败");
        "历史导入事务失败".to_owned()
    };
    let mut tx = state
        .db
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(db_error)?;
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
        let links = exported_links(message);
        let date = message
            .get("date")
            .and_then(Value::as_str)
            .filter(|date| !date.is_empty())
            .map(str::to_owned);
        let ingested = pipeline::ingest_tx(
            &mut tx,
            &source_id,
            &message_id.to_string(),
            &post_url,
            &title,
            &text,
        )
        .await?;
        let raw = message.to_string();
        let prior: Option<String> = sqlx::query_scalar(
            "SELECT raw_json FROM telegram_history WHERE evidence_id=? ORDER BY id DESC LIMIT 1",
        )
        .bind(&ingested.id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?;
        if prior.as_ref() == Some(&raw) {
            result.skipped += 1;
            continue;
        }

        sqlx::query("INSERT INTO telegram_history(evidence_id,revision,raw_json,original_date,links_json) VALUES(?,?,?,?,?)")
            .bind(ingested.id).bind(ingested.revision).bind(raw).bind(date).bind(json!(links).to_string()).execute(&mut *tx).await.map_err(db_error)?;
        result.imported += 1;
    }
    tx.commit().await.map_err(db_error)?;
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
    for entities in [
        message["text_entities"].as_array(),
        message["text"].as_array(),
    ]
    .into_iter()
    .flatten()
    {
        for entity in entities {
            if let Some(href) = entity.get("href").and_then(Value::as_str) {
                candidates.push(href.to_owned());
            }
            if let Some(text) = entity
                .get("text")
                .and_then(Value::as_str)
                .filter(|_| entity["type"] == "link")
            {
                candidates.push(text.to_owned());
            }
        }
    }
    if let Some(text) = message.get("text") {
        // 只对纯文本补充链接，区分 Markdown 的 ](、地址内成对的括号和紧随括号的说明。
        static LINK: LazyLock<regex::Regex> = LazyLock::new(|| {
            regex::Regex::new(
                r#"https?://(?:[^\s<>"，。；【】（）()\[\]]|\([^\s()]*\)|\[[^\s\[\]]*\])+"#,
            )
            .unwrap()
        });
        for part in text
            .as_array()
            .map_or_else(|| vec![text], |a| a.iter().collect())
        {
            if part["type"] == "link" {
                continue;
            }
            if let Some(plain) = part.as_str().or_else(|| part["text"].as_str()) {
                candidates.extend(
                    LINK.find_iter(plain)
                        .map(|m| m.as_str().trim_end_matches(['.', ',', '?']).to_owned()),
                );
            }
        }
    }
    candidates.retain(|url| pipeline::validate_public_link(url).is_ok());
    candidates.sort();
    candidates.dedup();
    candidates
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

    #[test]
    fn markdown_and_parenthetical_links_stop_before_commentary() {
        let message = json!({"text":concat!(
            "github主页：[https://github.com/jyxjyx1234](https://github.com/jyxjyx1234)\n",
            "使用工具Binary-Patcher (https://github.com/100pangci/Binary-Patcher-Rs)打包生成增量补丁\n",
            "https://example.org/path_(edition)?page=2（说明）"
        )});
        assert_eq!(
            exported_links(&message),
            [
                "https://example.org/path_(edition)?page=2",
                "https://github.com/100pangci/Binary-Patcher-Rs",
                "https://github.com/jyxjyx1234"
            ]
        );
    }
}
