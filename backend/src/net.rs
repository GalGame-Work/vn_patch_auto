// SPDX-License-Identifier: MPL-2.0
// License terms: https://www.mozilla.org/MPL/2.0/

//! 统一的外网访问安全策略：只允许公网 HTTP(S)，禁止凭据、私网地址、
//! DNS 解析到私网地址。重定向最多跟随若干跳，且每一跳都重新执行完整的
//! 公网校验与 DNS 固定，禁止 HTTPS 降级到 HTTP。用于网页抓取、下载和订阅。

use crate::providers::is_public_ip;
use reqwest::header::LOCATION;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;
use url::Url;

const MAX_REDIRECTS: usize = 5;

/// 校验一个面向公网的链接：HTTP(S)、无凭据、主机不是本机/私网名称或地址。
pub fn validate_public_link(value: &str) -> Result<Url, String> {
    let url = Url::parse(value).map_err(|_| "链接格式无效".to_owned())?;
    if !matches!(url.scheme(), "https" | "http")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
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
        .is_ok_and(|ip| !is_public_ip(ip));
    if local_name || private_address {
        return Err("链接必须指向公开主机".into());
    }
    Ok(url)
}

/// 解析主机名，要求所有地址都是公网地址。返回固定解析结果，避免 DNS 重绑定。
pub async fn resolve_public(host: &str, port: u16) -> Result<Vec<SocketAddr>, String> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        if !is_public_ip(ip) {
            return Err("禁止访问非公网地址".into());
        }
        return Ok(vec![SocketAddr::new(ip, port)]);
    }
    let addresses: Vec<_> = tokio::net::lookup_host((host, port))
        .await
        .map_err(|_| "DNS 查询失败".to_owned())?
        .collect();
    if addresses.is_empty() || addresses.iter().any(|addr| !is_public_ip(addr.ip())) {
        return Err("主机名未解析到安全的公网地址".into());
    }
    Ok(addresses)
}

/// 发起一次公网 GET，并安全跟随重定向。
///
/// 每一跳都重新校验 URL、重新解析 DNS 并固定解析结果，因此重定向不能被用来
/// 绕过私网/本机限制；同时禁止 HTTPS 降级为 HTTP。返回最终响应与实际 URL。
pub async fn get_public(
    url: &Url,
    timeout: Duration,
    connect_timeout: Duration,
    timeout_message: &'static str,
    user_agent: &str,
) -> Result<(reqwest::Response, Url), String> {
    let mut current = url.clone();
    let mut require_https = current.scheme() == "https";
    for hop in 0..=MAX_REDIRECTS {
        let parsed = validate_public_link(current.as_str())?;
        if require_https && parsed.scheme() != "https" {
            return Err("重定向不得从 HTTPS 降级为 HTTP".into());
        }
        require_https |= parsed.scheme() == "https";
        let host = parsed
            .host_str()
            .ok_or_else(|| "URL 缺少主机名".to_owned())?
            .to_owned();
        let port = parsed.port_or_known_default().unwrap_or(443);
        let addrs = resolve_public(&host, port).await?;
        let client = reqwest::Client::builder()
            .timeout(timeout)
            .connect_timeout(connect_timeout)
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .resolve_to_addrs(&host, &addrs)
            .user_agent(user_agent)
            .build()
            .map_err(|_| "创建网络客户端失败".to_owned())?;
        let response = client
            .get(parsed.clone())
            .send()
            .await
            .map_err(|_| timeout_message.to_owned())?;
        if response.status().is_redirection() {
            if hop == MAX_REDIRECTS {
                return Err(format!("重定向超过 {MAX_REDIRECTS} 跳限制"));
            }
            let location = response
                .headers()
                .get(LOCATION)
                .and_then(|value| value.to_str().ok())
                .ok_or_else(|| "重定向缺少 Location".to_owned())?;
            current = parsed
                .join(location)
                .map_err(|_| "重定向目标链接无效".to_owned())?;
            continue;
        }
        return Ok((response, parsed));
    }
    Err("重定向次数过多".into())
}

/// 抓取公网资源，带大小上限、安全重定向、固定 DNS 解析结果。
pub async fn fetch_public_bytes(url: &Url, max_bytes: usize) -> Result<Vec<u8>, String> {
    let (response, _) = get_public(
        url,
        Duration::from_secs(20),
        Duration::from_secs(8),
        "网络请求失败",
        "vn-patch-auto/0.2 (+patch archive research)",
    )
    .await?;
    let mut response = response
        .error_for_status()
        .map_err(|_| "目标站点返回错误状态".to_owned())?;
    if response
        .content_length()
        .is_some_and(|length| length > max_bytes as u64)
    {
        return Err(format!("响应超过 {} 字节限制", max_bytes));
    }
    let capacity = response
        .content_length()
        .unwrap_or_default()
        .min(max_bytes as u64) as usize;
    let mut bytes = Vec::with_capacity(capacity);
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "读取响应失败".to_owned())?
    {
        if bytes.len().saturating_add(chunk.len()) > max_bytes {
            return Err(format!("响应超过 {} 字节限制", max_bytes));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

/// 将 HTML 粗略转为文本（去脚本/样式/标签，保留换行）。这不是浏览器级渲染，
/// 只用于把正文交给模型；原始内容始终另存为证据。
pub fn html_to_text(html: &str) -> String {
    let mut output = String::with_capacity(html.len() / 2);
    let mut chars = html.chars().peekable();
    let mut in_tag = false;
    let mut tag = String::new();
    let mut block_tags = 0usize;
    while let Some(ch) = chars.next() {
        if !in_tag {
            if ch == '<' {
                in_tag = true;
                tag.clear();
            } else {
                output.push(ch);
            }
            continue;
        }
        if ch == '>' {
            in_tag = false;
            let name = tag
                .trim()
                .trim_start_matches('/')
                .split_whitespace()
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();
            if matches!(
                name.as_str(),
                "p" | "div" | "br" | "li" | "tr" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
            ) {
                block_tags += 1;
                output.push('\n');
            }
            if name == "script" || name == "style" {
                // 跳过脚本/样式内容直到对应结束标签。
                let closing = format!("</{name}");
                let mut tail = String::new();
                for c in chars.by_ref() {
                    tail.push(c);
                    if tail.to_ascii_lowercase().ends_with(&closing) {
                        break;
                    }
                }
            }
            continue;
        }
        tag.push(ch);
    }
    let _ = block_tags;
    output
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
            "https://user:pw@example.org/x",
        ] {
            assert!(validate_public_link(url).is_err(), "accepted {url}");
        }
        assert!(validate_public_link("https://example.org/release").is_ok());
    }

    #[test]
    fn html_text_strips_tags_and_scripts() {
        let text = html_to_text("<h1>标题</h1><script>alert(1)</script><p>正文<br>第二行</p>");
        assert!(text.contains("标题"));
        assert!(text.contains("正文"));
        assert!(!text.contains("alert"));
        assert!(!text.contains('<'));
    }
}
