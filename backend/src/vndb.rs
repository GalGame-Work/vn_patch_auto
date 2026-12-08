// SPDX-License-Identifier: MPL-2.0
// License terms: https://www.mozilla.org/MPL/2.0/

//! VNDB 公开 API 封装。只做只读查询；不在模型上下文中携带任何凭据。

use serde_json::{json, Value};
use std::time::Duration;

const VN_ENDPOINT: &str = "https://api.vndb.org/kana/vn";
const RELEASE_ENDPOINT: &str = "https://api.vndb.org/kana/release";

#[derive(Debug, Clone)]
pub struct VndbGame {
    pub id: String,
    pub title: Option<String>,
    pub title_jp: Option<String>,
    pub aliases: Vec<String>,
    pub developer: Option<String>,
    pub released: Option<String>,
    pub image_url: Option<String>,
}

pub fn valid_id(id: &str) -> bool {
    id.strip_prefix('v')
        .is_some_and(|number| !number.is_empty() && number.chars().all(|c| c.is_ascii_digit()))
}

/// 查询作品候选。`requested_id` 存在时按精确 ID 查询；否则按关键词搜索。
/// 返回全部候选，匹配判断交给 Agent；只有合法 VNDB ID 的条目会被返回。
pub async fn search_candidates(
    http: &reqwest::Client,
    title: &str,
    requested_id: Option<&str>,
    results: usize,
) -> Result<Vec<VndbGame>, String> {
    let filters = match requested_id.filter(|id| valid_id(id)) {
        Some(id) => json!(["id", "=", id]),
        None => {
            if title.trim().is_empty() {
                return Ok(Vec::new());
            }
            json!(["search", "=", title.trim()])
        }
    };
    let response: Value = http
        .post(VN_ENDPOINT)
        .header("User-Agent", "vn-patch-auto/0.2")
        .json(&json!({
            "filters": filters,
            "fields": "id,title,title_jp,aliases,developers.name,released,image.url",
            "results": results.clamp(1, 20),
        }))
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|_| "VNDB 请求失败".to_owned())?
        .error_for_status()
        .map_err(|_| "VNDB 返回错误状态".to_owned())?
        .json()
        .await
        .map_err(|_| "VNDB 响应格式无效".to_owned())?;
    let results = response
        .get("results")
        .and_then(Value::as_array)
        .ok_or_else(|| "VNDB 响应缺少 results".to_owned())?;
    let mut games = Vec::new();
    for value in results {
        let Some(id) = value.get("id").and_then(Value::as_str) else {
            continue;
        };
        if !valid_id(id) {
            continue;
        }
        let aliases = value
            .get("aliases")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|item| !item.trim().is_empty())
                    .take(40)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let developer = value
            .get("developers")
            .and_then(Value::as_array)
            .and_then(|developers| {
                developers
                    .iter()
                    .filter_map(|developer| developer.get("name").and_then(Value::as_str))
                    .next()
            })
            .map(str::to_owned);
        games.push(VndbGame {
            id: id.to_owned(),
            title: value
                .get("title")
                .and_then(Value::as_str)
                .map(str::to_owned),
            title_jp: value
                .get("title_jp")
                .and_then(Value::as_str)
                .map(str::to_owned),
            aliases,
            developer,
            released: value
                .get("released")
                .and_then(Value::as_str)
                .map(str::to_owned),
            image_url: value
                .pointer("/image/url")
                .and_then(Value::as_str)
                .map(str::to_owned),
        });
    }
    Ok(games)
}

/// 查询作品的发行版本。体验版/试玩版会由上层排除。
pub async fn find_releases(
    http: &reqwest::Client,
    vndb_id: &str,
    results: i64,
) -> Result<Vec<Value>, String> {
    let response: Value = http
        .post(RELEASE_ENDPOINT)
        .header("User-Agent", "vn-patch-auto/0.2")
        .json(&json!({
            "filters": ["vn", "=", [vndb_id]],
            "fields": "id,title,released,platforms,languages,official",
            "results": results.clamp(1, 50),
        }))
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|_| "VNDB 发行版本请求失败".to_owned())?
        .error_for_status()
        .map_err(|_| "VNDB 发行版本返回错误状态".to_owned())?
        .json()
        .await
        .map_err(|_| "VNDB 发行版本响应格式无效".to_owned())?;
    let results = response
        .get("results")
        .and_then(Value::as_array)
        .ok_or_else(|| "VNDB 发行版本响应缺少 results".to_owned())?;
    Ok(results
        .iter()
        .filter_map(|value| {
            let id = value.get("id").and_then(Value::as_str)?;
            Some(json!({
                "vndb_release_id": id,
                "title": value.get("title").and_then(Value::as_str),
                "released": value.get("released").and_then(Value::as_str),
                "platforms": value.get("platforms").cloned().unwrap_or(Value::Array(vec![])),
                "languages": value.get("languages").cloned().unwrap_or(Value::Array(vec![])),
                "official": value.get("official").and_then(Value::as_bool),
                "likely_trial": value.get("title").and_then(Value::as_str).is_some_and(|title| {
                    let lower = title.to_ascii_lowercase();
                    lower.contains("trial") || lower.contains("demo") || title.contains("体験版")
                }),
            }))
        })
        .collect())
}

pub fn normalize(value: &str) -> String {
    value
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vndb_ids_are_validated() {
        assert!(valid_id("v17"));
        assert!(!valid_id("17"));
        assert!(!valid_id("v"));
        assert!(!valid_id("v1x"));
    }

    #[test]
    fn normalization_ignores_punctuation() {
        assert_eq!(normalize("Crimson—Chronicle!"), "crimsonchronicle");
        assert_eq!(normalize("紅の軌跡"), "紅の軌跡");
    }
}
