// SPDX-License-Identifier: MPL-2.0
// License terms: https://www.mozilla.org/MPL/2.0/

use std::{env, net::IpAddr, path::PathBuf, str::FromStr, time::Duration};
use thiserror::Error;
use url::Url;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeKind {
    Native,
    OpenCode,
}

impl RuntimeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            RuntimeKind::Native => "native",
            RuntimeKind::OpenCode => "opencode",
        }
    }
}

#[derive(Clone)]
pub struct OpenCodeConfig {
    pub server_url: String,
    pub password: Option<String>,
    pub agent: String,
    pub model: Option<String>,
    pub binary: String,
    pub directory: PathBuf,
    /// v2 API 认证头名称与方案；不同安装可能不同，默认 Bearer。
    pub auth_header: String,
    pub auth_scheme: String,
}

impl Default for OpenCodeConfig {
    fn default() -> Self {
        Self {
            server_url: "http://127.0.0.1:4096".into(),
            password: None,
            agent: "vn-patch".into(),
            model: None,
            binary: "opencode".into(),
            directory: PathBuf::from("."),
            auth_header: "Authorization".into(),
            auth_scheme: "Basic".into(),
        }
    }
}

#[derive(Clone)]
pub struct AgentConfig {
    pub runtime: RuntimeKind,
    pub base_url: Option<String>,
    pub api_key: Option<String>,
    pub model: Option<String>,
    pub fallback_models: Vec<String>,
    pub temperature: f32,
    pub max_output_tokens: u32,
    pub context_window: usize,
    pub max_steps: u32,
    pub max_tool_calls: u32,
    /// 发送给模型的单条工具结果字符上限；完整结果仍写入审计日志。
    pub max_tool_result_chars: usize,
    pub token_budget: u64,
    pub max_seconds: u64,
    pub max_cost_usd: f64,
    pub max_parallel: usize,
    /// 允许在配置的可信条件下自动审核与发布；默认关闭。
    pub auto_publish: bool,
    pub opencode: OpenCodeConfig,
}

impl AgentConfig {
    pub fn configured(&self) -> bool {
        match self.runtime {
            RuntimeKind::Native => {
                self.base_url.is_some() && self.api_key.is_some() && self.model.is_some()
            }
            RuntimeKind::OpenCode => {
                self.opencode.password.is_some() || !self.opencode.server_url.is_empty()
            }
        }
    }
}

#[derive(Clone)]
pub struct Config {
    pub limits: Limits,
    pub vt_key: Option<String>,
    pub vt_ttl: i64,
    pub database_url: String,
    pub host: String,
    pub port: u16,
    pub admin_token: Option<String>,
    pub telegram_bot_token: Option<String>,
    pub telegram_chat_id: Option<String>,
    pub publish_mode: String,
    pub poll_interval: Duration,
    pub github_token: Option<String>,
    pub agent: AgentConfig,
    pub sandbox_dir: PathBuf,
    /// 可版本化技能库根目录；默认相对进程工作目录的 skills。
    pub skills_dir: PathBuf,
    pub nas_roots: Vec<PathBuf>,
    pub agent_binary_patcher: Option<PathBuf>,
    pub mcp_token: Option<String>,
    /// MCP 工具端点对 OpenCode 可见的基地址；默认按本机回环推导。
    pub mcp_base_url: Option<String>,
    /// 可信来源类型，用于确定性自动发布策略（仍需 auto_publish=true）。
    pub trusted_source_kinds: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            limits: Limits::default(),
            vt_key: None,
            vt_ttl: 604800,
            database_url: "sqlite:./vn_patch.db".into(),
            host: "0.0.0.0".into(),
            port: 8080,
            admin_token: None,
            telegram_bot_token: None,
            telegram_chat_id: None,
            publish_mode: "manual".into(),
            poll_interval: Duration::from_secs(600),
            github_token: None,
            agent: AgentConfig {
                runtime: RuntimeKind::Native,
                base_url: None,
                api_key: None,
                model: None,
                fallback_models: Vec::new(),
                temperature: 0.2,
                max_output_tokens: 4096,
                context_window: 65_536,
                max_steps: 16,
                max_tool_calls: 32,
                max_tool_result_chars: 12_000,
                token_budget: 180_000,
                max_seconds: 360,
                max_cost_usd: 0.0,
                max_parallel: 2,
                auto_publish: false,
                opencode: OpenCodeConfig::default(),
            },
            sandbox_dir: PathBuf::from("./agent_sandbox"),
            skills_dir: PathBuf::from("skills"),
            nas_roots: Vec::new(),
            agent_binary_patcher: None,
            mcp_token: None,
            mcp_base_url: None,
            trusted_source_kinds: vec!["github_releases".into(), "rss".into(), "atom".into()],
        }
    }
}

#[derive(Clone, Debug)]
pub struct Limits {
    pub file: u64,
    pub task: u64,
    pub total: u64,
    pub expanded: u64,
    pub entries: usize,
    pub depth: usize,
    pub seconds: u64,
    pub memory: u64,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            file: 8 << 30,
            task: 64 << 30,
            total: 128 << 30,
            expanded: 32 << 30,
            entries: 50000,
            depth: 4,
            seconds: 1800,
            memory: 1536 << 20,
        }
    }
}
impl Limits {
    fn from_env() -> Self {
        let d = Self::default();
        let bytes = |name, default| env_parse::<u64>(name, default).clamp(1, 1 << 50);
        Self {
            file: bytes("ARTIFACT_FILE_BYTES", d.file),
            task: bytes("ARTIFACT_TASK_BYTES", d.task),
            total: bytes("ARTIFACT_TOTAL_BYTES", d.total),
            expanded: bytes("ARTIFACT_EXPANDED_BYTES", d.expanded),
            entries: env_parse("ARTIFACT_ENTRIES", d.entries).clamp(1, 100000),
            depth: env_parse("ARTIFACT_DEPTH", d.depth).clamp(1, 12),
            seconds: env_parse("ARTIFACT_SECONDS", d.seconds).clamp(1, 86400),
            memory: bytes("ARTIFACT_MEMORY_BYTES", d.memory),
        }
    }
}
fn env_nonempty(key: &str) -> Option<String> {
    env::var(key)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

fn env_parse<T: FromStr>(key: &str, default: T) -> T {
    env_nonempty(key)
        .and_then(|value| value.parse::<T>().ok())
        .unwrap_or(default)
}

fn env_bool(key: &str, default: bool) -> bool {
    env_nonempty(key)
        .map(|value| {
            matches!(
                value.to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
        .unwrap_or(default)
}

fn split_list(key: &str) -> Vec<String> {
    env_nonempty(key)
        .map(|value| {
            value
                .split(',')
                .map(|item| item.trim().to_owned())
                .filter(|item| !item.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

fn split_paths(key: &str) -> Vec<PathBuf> {
    env_nonempty(key)
        .map(|value| {
            value
                .split(':')
                .map(|item| item.trim())
                .filter(|item| !item.is_empty())
                .map(PathBuf::from)
                .collect()
        })
        .unwrap_or_default()
}

impl Config {
    pub fn from_env() -> Self {
        let poll_minutes = env_parse("POLL_INTERVAL_MINUTES", 10u64).clamp(1, 1440);
        let publish_mode = match env_nonempty("PUBLISH_MODE")
            .unwrap_or_else(|| "manual".into())
            .as_str()
        {
            "review" => "review",
            "automatic" => "automatic",
            _ => "manual",
        };
        let runtime = match env_nonempty("AGENT_RUNTIME").as_deref() {
            Some("opencode") => RuntimeKind::OpenCode,
            _ => RuntimeKind::Native,
        };
        let base_url = env_nonempty("AGENT_BASE_URL").or_else(|| env_nonempty("AI_BASE_URL"));
        let api_key = env_nonempty("AGENT_API_KEY").or_else(|| env_nonempty("AI_API_KEY"));
        let model = env_nonempty("AGENT_MODEL").or_else(|| env_nonempty("AI_MODEL"));

        let mut opencode = OpenCodeConfig::default();
        if let Some(value) = env_nonempty("OPENCODE_SERVER_URL") {
            opencode.server_url = value.trim_end_matches('/').to_owned();
        }
        opencode.password = env_nonempty("OPENCODE_PASSWORD");
        if let Some(value) = env_nonempty("OPENCODE_AGENT") {
            opencode.agent = value;
        }
        opencode.model = env_nonempty("OPENCODE_MODEL");
        if let Some(value) = env_nonempty("OPENCODE_BIN") {
            opencode.binary = value;
        }
        if let Some(value) = env_nonempty("OPENCODE_DIRECTORY") {
            opencode.directory = PathBuf::from(value);
        }
        if let Some(value) = env_nonempty("OPENCODE_AUTH_HEADER") {
            opencode.auth_header = value;
        }
        if let Some(value) = env_nonempty("OPENCODE_AUTH_SCHEME") {
            opencode.auth_scheme = value;
        }

        Self {
            database_url: env_nonempty("DATABASE_URL")
                .unwrap_or_else(|| "sqlite:./vn_patch.db".into()),
            host: env_nonempty("HOST").unwrap_or_else(|| "0.0.0.0".into()),
            port: env_parse("PORT", 8080u16),
            admin_token: env_nonempty("ADMIN_TOKEN"),
            limits: Limits::from_env(),
            vt_key: env_nonempty("VT_API_KEY"),
            vt_ttl: env_parse("VT_TTL_SECONDS", 604800_i64).clamp(60, 2592000),
            telegram_bot_token: env_nonempty("TELEGRAM_BOT_TOKEN"),
            telegram_chat_id: env_nonempty("TELEGRAM_CHAT_ID"),
            publish_mode: publish_mode.into(),
            poll_interval: Duration::from_secs(poll_minutes * 60),
            github_token: env_nonempty("GITHUB_TOKEN"),
            agent: AgentConfig {
                runtime,
                base_url,
                api_key,
                model,
                fallback_models: split_list("AGENT_FALLBACK_MODELS"),
                temperature: env_parse("AGENT_TEMPERATURE", 0.2f32).clamp(0.0, 2.0),
                max_output_tokens: env_parse("AGENT_MAX_OUTPUT_TOKENS", 4096u32).clamp(256, 32_768),
                context_window: env_parse("AGENT_CONTEXT_WINDOW", 65_536usize).max(4_096),
                max_steps: env_parse("AGENT_MAX_STEPS", 16u32).clamp(1, 64),
                max_tool_calls: env_parse("AGENT_MAX_TOOL_CALLS", 32u32).clamp(1, 128),
                max_tool_result_chars: env_parse("AGENT_MAX_TOOL_RESULT_CHARS", 12_000usize)
                    .clamp(1_000, 100_000),
                token_budget: env_parse("AGENT_TOKEN_BUDGET", 180_000u64).max(1_000),
                max_seconds: env_parse("AGENT_MAX_SECONDS", 360u64).clamp(10, 3_600),
                max_cost_usd: env_parse("AGENT_COST_BUDGET_USD", 0.0f64).max(0.0),
                max_parallel: env_parse("AGENT_MAX_PARALLEL", 2usize).clamp(1, 16),
                auto_publish: env_bool("AGENT_AUTO_PUBLISH", false),
                opencode,
            },
            sandbox_dir: PathBuf::from(
                env_nonempty("AGENT_SANDBOX_DIR").unwrap_or_else(|| "./agent_sandbox".into()),
            ),
            skills_dir: PathBuf::from(
                env_nonempty("AGENT_SKILLS_DIR").unwrap_or_else(|| "skills".into()),
            ),
            nas_roots: split_paths("AGENT_NAS_ROOTS"),
            agent_binary_patcher: env_nonempty("AGENT_BINARY_PATCHER_BIN").map(PathBuf::from),
            mcp_token: env_nonempty("AGENT_MCP_TOKEN"),
            mcp_base_url: env_nonempty("AGENT_MCP_BASE_URL"),
            trusted_source_kinds: {
                let values = split_list("AGENT_TRUSTED_SOURCES");
                if values.is_empty() {
                    vec!["github_releases".into(), "rss".into(), "atom".into()]
                } else {
                    values
                }
            },
        }
    }

    pub fn telegram_enabled(&self) -> bool {
        self.telegram_bot_token.is_some() && self.telegram_chat_id.is_some()
    }

    pub fn agent_ready(&self) -> bool {
        self.agent.configured()
    }
}

#[derive(Debug, Error)]
pub enum EndpointError {
    #[error("模型服务地址无效")]
    Invalid,
    #[error("远程模型服务必须使用 HTTPS，或指向本机回环地址")]
    Insecure,
}

/// 规范化 OpenAI 兼容的 chat completions 地址。
/// 允许无 HTTP 凭据；远程必须 HTTPS，回环允许 HTTP。
pub fn chat_completions_endpoint(base: &str) -> Result<Url, EndpointError> {
    let mut url = Url::parse(base).map_err(|_| EndpointError::Invalid)?;
    if !url.username().is_empty() || url.password().is_some() || url.host_str().is_none() {
        return Err(EndpointError::Invalid);
    }
    let host = url.host_str().unwrap_or_default();
    let loopback = host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<IpAddr>()
            .is_ok_and(|address| address.is_loopback());
    if url.scheme() != "https" && !(url.scheme() == "http" && loopback) {
        return Err(EndpointError::Insecure);
    }
    let path = url.path().trim_end_matches('/');
    if !path.ends_with("/chat/completions") {
        url.set_path(&format!("{path}/chat/completions"));
    }
    Ok(url)
}

pub fn sqlite_options(
    database_url: &str,
) -> Result<sqlx::sqlite::SqliteConnectOptions, sqlx::Error> {
    let mut options = sqlx::sqlite::SqliteConnectOptions::from_str(database_url)?
        .create_if_missing(true)
        .foreign_keys(true)
        .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal)
        .busy_timeout(Duration::from_secs(10));
    // SQLite 的相对路径以进程工作目录为基准。
    if database_url == "sqlite::memory:" {
        options = options.shared_cache(true);
    }
    Ok(options)
}
