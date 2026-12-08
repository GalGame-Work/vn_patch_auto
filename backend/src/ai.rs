// SPDX-License-Identifier: MPL-2.0
// License terms: https://www.mozilla.org/MPL/2.0/

use crate::{config::Config, models::Extraction};
use serde_json::{json, Value};
use std::net::IpAddr;
use thiserror::Error;
use url::Url;

#[derive(Debug, Error)]
pub enum AiError {
    #[error("模型服务请求失败")]
    Request(#[from] reqwest::Error),
    #[error("模型响应格式无效")]
    Response,
    #[error("AI 服务地址配置无效：远程地址必须使用 HTTPS")]
    Endpoint,
}

pub async fn extract(
    http: &reqwest::Client,
    config: &Config,
    title: &str,
    body: &str,
    source_url: &str,
) -> Result<Option<Extraction>, AiError> {
    if !config.ai_enabled() {
        return Ok(None);
    }
    let base = config.ai_base_url.as_deref().unwrap_or_default();
    let endpoint = ai_endpoint(base)?;
    let schema = extraction_schema();
    let prompt = format!(
        "从下面公开发布内容中提取汉化补丁信息。禁止猜测或补全原文没有且无法由来源验证的信息；无法确认的字段填 null。confidence 表示整体抽取可信度，范围 0 到 1。摘要用简体中文，安装说明尽量保留原文步骤。\n来源链接：{source_url}\n标题：{title}\n正文：{}",
        body.chars().take(24_000).collect::<String>()
    );
    let response: Value = http.post(endpoint)
        .bearer_auth(config.ai_api_key.as_deref().unwrap_or_default())
        .json(&json!({
            "model": config.ai_model,
            "temperature": 0,
            "max_tokens": 1600,
            "messages": [
                {"role":"system", "content":"你是严谨的数据抽取器。只输出符合 JSON Schema 的 JSON。"},
                {"role":"user", "content":prompt}
            ],
            "response_format": {
                "type":"json_schema",
                "json_schema":{"name":"vn_patch_extraction", "strict":true, "schema":schema}
            }
        }))
        .timeout(std::time::Duration::from_secs(60))
        .send().await?.error_for_status()?.json().await?;
    let content = response
        .pointer("/choices/0/message/content")
        .and_then(Value::as_str)
        .ok_or(AiError::Response)?;
    let mut extraction: Extraction =
        serde_json::from_str(content).map_err(|_| AiError::Response)?;
    if !extraction.confidence.is_finite() {
        extraction.confidence = 0.0;
    }
    extraction.confidence = extraction.confidence.clamp(0.0, 1.0);
    for value in [
        &mut extraction.original_title,
        &mut extraction.chinese_title,
        &mut extraction.english_title,
        &mut extraction.group_name,
        &mut extraction.patch_title,
        &mut extraction.version,
        &mut extraction.applies_to,
        &mut extraction.patch_type,
        &mut extraction.summary_zh,
        &mut extraction.install_instructions,
        &mut extraction.cover_url,
        &mut extraction.vndb_id,
    ] {
        if value.as_ref().is_some_and(|s| s.trim().is_empty()) {
            *value = None;
        }
    }
    Ok(Some(extraction))
}

fn ai_endpoint(base: &str) -> Result<Url, AiError> {
    let mut url = Url::parse(base).map_err(|_| AiError::Endpoint)?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(AiError::Endpoint);
    }
    let host = url.host_str().ok_or(AiError::Endpoint)?;
    let loopback = host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<IpAddr>()
            .is_ok_and(|address| address.is_loopback());
    if url.scheme() != "https" && !(url.scheme() == "http" && loopback) {
        return Err(AiError::Endpoint);
    }

    let path = url.path().trim_end_matches('/');
    if !path.ends_with("/chat/completions") {
        url.set_path(&format!("{}/chat/completions", path));
    }
    Ok(url)
}

fn extraction_schema() -> Value {
    let nullable_string = json!({"type":["string","null"]});
    json!({
        "type":"object",
        "additionalProperties":false,
        "properties":{
            "original_title":nullable_string,
            "chinese_title":nullable_string,
            "english_title":nullable_string,
            "group_name":nullable_string,
            "patch_title":nullable_string,
            "version":nullable_string,
            "applies_to":nullable_string,
            "patch_type":nullable_string,
            "summary_zh":nullable_string,
            "install_instructions":nullable_string,
            "cover_url":nullable_string,
            "vndb_id":nullable_string,
            "is_update":{"type":"boolean"},
            "confidence":{"type":"number","minimum":0,"maximum":1}
        },
        "required":[
            "original_title","chinese_title","english_title","group_name","patch_title",
            "version","applies_to","patch_type","summary_zh","install_instructions",
            "cover_url","vndb_id","is_update","confidence"
        ]
    })
}
