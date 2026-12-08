// SPDX-License-Identifier: MPL-2.0
// License terms: https://www.mozilla.org/MPL/2.0/

use async_trait::async_trait;
use feed_rs::parser;
use serde::Deserialize;
use serde_json::Value;
use std::{
    net::{IpAddr, SocketAddr},
    time::Duration,
};
use thiserror::Error;
use url::Url;

#[derive(Debug, Clone)]
pub struct SourceRow {
    pub id: String,
    pub kind: String,
    pub config: Value,
}

#[derive(Debug, Clone)]
pub struct IncomingItem {
    pub external_id: String,
    pub url: String,
    pub title: String,
    pub content: String,
}

#[derive(Debug, Error)]
pub enum ProviderError {
    #[error("配置无效：{0}")]
    InvalidConfig(String),
    #[error("数据源请求失败")]
    Request(#[from] reqwest::Error),
    #[error("数据源响应无效")]
    Parse(String),
    #[error("该数据源类型尚无可用的公开读取接口")]
    Unsupported,
}

#[async_trait]
pub trait SourceProvider: Send + Sync {
    async fn fetch(
        &self,
        source: &SourceRow,
        http: &reqwest::Client,
        github_token: Option<&str>,
    ) -> Result<Vec<IncomingItem>, ProviderError>;
}

pub async fn fetch_source(
    source: &SourceRow,
    http: &reqwest::Client,
    github_token: Option<&str>,
) -> Result<Vec<IncomingItem>, ProviderError> {
    match source.kind.as_str() {
        "github_releases" => GithubReleases.fetch(source, http, github_token).await,
        "rss" | "atom" => FeedProvider.fetch(source, http, github_token).await,
        // 网站抓取和 Telegram 频道读取需要站点专属协议或 MTProto 客户端，暂不伪装成通用实现。
        "website" | "telegram" => Err(ProviderError::Unsupported),
        "manual" | "community" => Ok(Vec::new()),
        _ => Err(ProviderError::InvalidConfig("未知数据源类型".into())),
    }
}

struct GithubReleases;
#[derive(Deserialize)]
struct GithubRelease {
    id: u64,
    html_url: String,
    name: Option<String>,
    tag_name: Option<String>,
    body: Option<String>,
    draft: bool,
}

#[async_trait]
impl SourceProvider for GithubReleases {
    async fn fetch(
        &self,
        source: &SourceRow,
        http: &reqwest::Client,
        github_token: Option<&str>,
    ) -> Result<Vec<IncomingItem>, ProviderError> {
        let repo = source
            .config
            .get("repo")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                ProviderError::InvalidConfig(
                    "github_releases 需要 config.repo（owner/repo）".into(),
                )
            })?;
        let parts: Vec<_> = repo.split('/').collect();
        if parts.len() != 2
            || parts.iter().any(|p| {
                p.is_empty()
                    || !p
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
            })
        {
            return Err(ProviderError::InvalidConfig(
                "config.repo 格式必须为 owner/repo".into(),
            ));
        }
        let url = format!("https://api.github.com/repos/{repo}/releases?per_page=20");
        let mut request = http
            .get(url)
            .header("User-Agent", "vn-patch-auto/0.1")
            .header("Accept", "application/vnd.github+json");
        if let Some(token) = github_token.filter(|token| !token.trim().is_empty()) {
            request = request.bearer_auth(token);
        }
        let response = request.send().await?.error_for_status()?;
        let releases: Vec<GithubRelease> = response.json().await?;
        Ok(releases
            .into_iter()
            .filter(|r| !r.draft)
            .map(|release| {
                let title = release
                    .name
                    .or_else(|| release.tag_name.clone())
                    .unwrap_or_else(|| "GitHub Release".into());
                let content = format!(
                    "版本：{}\n\n{}",
                    release.tag_name.unwrap_or_default(),
                    release.body.unwrap_or_default()
                );
                IncomingItem {
                    external_id: release.id.to_string(),
                    url: release.html_url,
                    title,
                    content,
                }
            })
            .collect())
    }
}

const MAX_FEED_BYTES: usize = 2_000_000;

struct FeedProvider;

#[async_trait]
impl SourceProvider for FeedProvider {
    async fn fetch(
        &self,
        source: &SourceRow,
        _http: &reqwest::Client,
        _github_token: Option<&str>,
    ) -> Result<Vec<IncomingItem>, ProviderError> {
        let feed_url = source
            .config
            .get("url")
            .and_then(Value::as_str)
            .ok_or_else(|| ProviderError::InvalidConfig("RSS/Atom 数据源需要 config.url".into()))?;
        let parsed =
            Url::parse(feed_url).map_err(|e| ProviderError::InvalidConfig(e.to_string()))?;
        let authority = parsed
            .as_str()
            .split_once("://")
            .map(|(_, rest)| rest.split('/').next().unwrap_or(""))
            .unwrap_or("");
        if parsed.scheme() != "https" || parsed.username() != "" || authority.contains('@') {
            return Err(ProviderError::InvalidConfig(
                "RSS/Atom 地址必须使用无凭据的 HTTPS URL".into(),
            ));
        }
        let host = parsed
            .host_str()
            .ok_or_else(|| ProviderError::InvalidConfig("URL 缺少主机名".into()))?
            .to_owned();
        let port = parsed.port_or_known_default().unwrap_or(443);
        let addrs = resolve_public(&host, port).await?;
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .connect_timeout(Duration::from_secs(8))
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .resolve_to_addrs(&host, &addrs)
            .build()?;
        let mut response = client
            .get(parsed)
            .header("User-Agent", "vn-patch-auto/0.1 (+public feed reader)")
            .send()
            .await?
            .error_for_status()?;
        if response
            .content_length()
            .is_some_and(|length| length > MAX_FEED_BYTES as u64)
        {
            return Err(ProviderError::Parse("Feed 超过 2 MB 限制".into()));
        }
        let capacity = response
            .content_length()
            .unwrap_or_default()
            .min(MAX_FEED_BYTES as u64) as usize;
        let mut bytes = Vec::with_capacity(capacity);
        while let Some(chunk) = response.chunk().await? {
            append_feed_chunk(&mut bytes, &chunk)?;
        }
        let feed = parser::parse(&bytes[..]).map_err(|e| ProviderError::Parse(e.to_string()))?;
        Ok(feed
            .entries
            .into_iter()
            .filter_map(|entry| {
                let link = entry
                    .links
                    .iter()
                    .find(|l| l.rel.as_deref().is_none_or(|r| r == "alternate"))?
                    .href
                    .clone();
                let title = entry
                    .title
                    .map(|t| t.content)
                    .unwrap_or_else(|| "未命名条目".into());
                let content = entry
                    .content
                    .and_then(|c| c.body)
                    .or_else(|| entry.summary.map(|s| s.content))
                    .unwrap_or_default();
                let external_id = entry.id;
                Some(IncomingItem {
                    external_id,
                    url: link,
                    title,
                    content,
                })
            })
            .collect())
    }
}

fn append_feed_chunk(buffer: &mut Vec<u8>, chunk: &[u8]) -> Result<(), ProviderError> {
    if buffer.len().saturating_add(chunk.len()) > MAX_FEED_BYTES {
        return Err(ProviderError::Parse("Feed 超过 2 MB 限制".into()));
    }
    buffer.extend_from_slice(chunk);
    Ok(())
}

async fn resolve_public(host: &str, port: u16) -> Result<Vec<SocketAddr>, ProviderError> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        if !is_public_ip(ip) {
            return Err(ProviderError::InvalidConfig("禁止访问非公网地址".into()));
        }
        return Ok(vec![SocketAddr::new(ip, port)]);
    }
    let addresses: Vec<_> = tokio::net::lookup_host((host, port))
        .await
        .map_err(|e| ProviderError::InvalidConfig(format!("DNS 查询失败：{e}")))?
        .collect();
    if addresses.is_empty() || addresses.iter().any(|addr| !is_public_ip(addr.ip())) {
        return Err(ProviderError::InvalidConfig(
            "主机名未解析到安全的公网地址".into(),
        ));
    }
    Ok(addresses)
}

pub(crate) fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, _, _] = ip.octets();
            !(ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || ip.is_unspecified()
                || ip.is_multicast()
                || a == 0
                || a >= 224
                || (a == 100 && (64..=127).contains(&b))
                || (a == 192 && b == 0)
                || (a == 192 && b == 0 && ip.octets()[2] == 2)
                || (a == 198 && (b == 18 || b == 19 || b == 51))
                || (a == 203 && b == 0))
        }
        IpAddr::V6(ip) => {
            !(ip.is_loopback()
                || ip.is_unspecified()
                || ip.is_multicast()
                || ip.is_unique_local()
                || ip.is_unicast_link_local()
                || ip
                    .to_ipv4_mapped()
                    .is_some_and(|mapped| !is_public_ip(IpAddr::V4(mapped))))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feed_size_limit_is_enforced_before_appending() {
        let mut bytes = vec![0; MAX_FEED_BYTES - 1];
        append_feed_chunk(&mut bytes, b"x").unwrap();
        assert_eq!(bytes.len(), MAX_FEED_BYTES);
        assert!(append_feed_chunk(&mut bytes, b"x").is_err());
        assert_eq!(bytes.len(), MAX_FEED_BYTES);
    }

    #[test]
    fn public_ip_check_rejects_private_and_accepts_public_addresses() {
        assert!(!is_public_ip("127.0.0.1".parse().unwrap()));
        assert!(!is_public_ip("192.168.1.1".parse().unwrap()));
        assert!(!is_public_ip("::1".parse().unwrap()));
        assert!(is_public_ip("1.1.1.1".parse().unwrap()));
    }
}
