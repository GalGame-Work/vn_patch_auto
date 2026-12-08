// SPDX-License-Identifier: MPL-2.0
// License terms: https://www.mozilla.org/MPL/2.0/

use serde_json::{json, Value};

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

pub async fn find_game(
    http: &reqwest::Client,
    title: &str,
    requested_id: Option<&str>,
) -> Option<VndbGame> {
    if title.trim().is_empty() && requested_id.is_none() {
        return None;
    }
    let filters = if let Some(id) = requested_id.filter(|id| valid_id(id)) {
        json!(["id", "=", id])
    } else {
        json!(["search", "=", title.trim()])
    };
    let response: Value = http
        .post("https://api.vndb.org/kana/vn")
        .header("User-Agent", "vn-patch-auto/0.1")
        .json(&json!({
            "filters":filters,
            "fields":"id,title,title_jp,aliases,developers.name,released,image.url",
            "results":10
        }))
        .timeout(std::time::Duration::from_secs(12))
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?
        .json()
        .await
        .ok()?;
    let results = response.get("results")?.as_array()?;
    results.iter().find_map(|value| {
        let id = value.get("id")?.as_str()?.to_owned();
        if !valid_id(&id) {
            return None;
        }
        if let Some(wanted) = requested_id.filter(|wanted| valid_id(wanted)) {
            if wanted != id || (!title.trim().is_empty() && !title_matches(title, value)) {
                return None;
            }
        } else if !title_matches(title, value) {
            return None;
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
                    .filter_map(|d| d.get("name").and_then(Value::as_str))
                    .next()
            })
            .map(str::to_owned);
        let image_url = value
            .pointer("/image/url")
            .and_then(Value::as_str)
            .map(str::to_owned);
        Some(VndbGame {
            id,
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
            image_url,
        })
    })
}

fn valid_id(id: &str) -> bool {
    id.strip_prefix('v')
        .is_some_and(|number| !number.is_empty() && number.chars().all(|c| c.is_ascii_digit()))
}

fn title_matches(query: &str, result: &Value) -> bool {
    let query = normalize(query);
    if query.is_empty() {
        return false;
    }
    let candidates = ["title", "title_jp"]
        .into_iter()
        .filter_map(|key| result.get(key).and_then(Value::as_str))
        .chain(
            result
                .get("aliases")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str),
        );
    candidates
        .into_iter()
        .any(|candidate| normalize(candidate) == query)
}

pub fn normalize(value: &str) -> String {
    value
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}
