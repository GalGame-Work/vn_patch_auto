// SPDX-License-Identifier: MPL-2.0
// License terms: https://www.mozilla.org/MPL/2.0/

use std::{env, str::FromStr, time::Duration};

#[derive(Clone)]
pub struct Config {
    pub database_url: String,
    pub host: String,
    pub port: u16,
    pub ai_base_url: Option<String>,
    pub ai_api_key: Option<String>,
    pub ai_model: Option<String>,
    pub telegram_bot_token: Option<String>,
    pub telegram_chat_id: Option<String>,
    pub admin_token: Option<String>,
    pub publish_mode: String,
    pub poll_interval: Duration,
}

impl Config {
    pub fn from_env() -> Self {
        let poll_minutes = env::var("POLL_INTERVAL_MINUTES")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(10)
            .clamp(1, 1440);
        let publish_mode = match env::var("PUBLISH_MODE")
            .unwrap_or_else(|_| "manual".into())
            .as_str()
        {
            "review" => "review",
            "automatic" => "automatic",
            _ => "manual",
        };
        Self {
            database_url: env::var("DATABASE_URL")
                .unwrap_or_else(|_| "sqlite:./vn_patch.db".into()),
            host: env::var("HOST").unwrap_or_else(|_| "0.0.0.0".into()),
            port: env::var("PORT")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(8080),
            ai_base_url: env::var("AI_BASE_URL")
                .ok()
                .filter(|v| !v.trim().is_empty()),
            ai_api_key: env::var("AI_API_KEY").ok().filter(|v| !v.trim().is_empty()),
            ai_model: env::var("AI_MODEL").ok().filter(|v| !v.trim().is_empty()),
            telegram_bot_token: env::var("TELEGRAM_BOT_TOKEN")
                .ok()
                .filter(|v| !v.trim().is_empty()),
            telegram_chat_id: env::var("TELEGRAM_CHAT_ID")
                .ok()
                .filter(|v| !v.trim().is_empty()),
            admin_token: env::var("ADMIN_TOKEN")
                .ok()
                .filter(|v| !v.trim().is_empty()),
            publish_mode: publish_mode.into(),
            poll_interval: Duration::from_secs(poll_minutes * 60),
        }
    }

    pub fn ai_enabled(&self) -> bool {
        self.ai_base_url.is_some() && self.ai_api_key.is_some() && self.ai_model.is_some()
    }

    pub fn telegram_enabled(&self) -> bool {
        self.telegram_bot_token.is_some() && self.telegram_chat_id.is_some()
    }
}

pub fn sqlite_options(
    database_url: &str,
) -> Result<sqlx::sqlite::SqliteConnectOptions, sqlx::Error> {
    let mut options = sqlx::sqlite::SqliteConnectOptions::from_str(database_url)?
        .create_if_missing(true)
        .foreign_keys(true)
        .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal)
        .busy_timeout(Duration::from_secs(5));
    // SQLite 的相对路径以进程工作目录为基准。
    if database_url == "sqlite::memory:" {
        options = options.shared_cache(true);
    }
    Ok(options)
}
