// SPDX-License-Identifier: MPL-2.0
// License terms: https://www.mozilla.org/MPL/2.0/

mod agent;
mod archive_index;
mod config;
mod history;
mod mcp;
mod models;
mod net;
mod pipeline;
mod providers;
mod quarantine;
mod routes;
mod skills;
mod state;
mod tools;
mod vndb;
mod worker;

use config::{sqlite_options, Config};
use skills::SkillCatalog;
use sqlx::sqlite::SqlitePoolOptions;
use state::{AppState, Sandbox, SubmissionLimiter, TaskManager};
use std::{net::SocketAddr, path::Path, sync::Arc, time::Duration};
use tower_http::trace::TraceLayer;
use tracing_subscriber::EnvFilter;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::args().nth(1).as_deref() == Some("--archive-worker") {
        quarantine::decoder::worker();
    }
    serve()
}

#[tokio::main]
async fn serve() -> Result<(), Box<dyn std::error::Error>> {
    dotenvy::dotenv().ok();
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .with_target(false)
        .init();

    let cfg = Config::from_env();
    prepare_sqlite_parent(&cfg.database_url)?;
    let pool = SqlitePoolOptions::new()
        .max_connections(8)
        .connect_with(sqlite_options(&cfg.database_url)?)
        .await?;
    sqlx::migrate!("./migrations").run(&pool).await?;

    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .connect_timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .user_agent("vn-patch-auto/0.2")
        .build()?;
    let skills = SkillCatalog::from_dir(&cfg.skills_dir);
    if skills.is_empty() {
        tracing::warn!("skills 目录为空或不存在；Agent 将没有可加载的处理经验");
    } else {
        tracing::info!("已加载 {} 个技能索引", skills.summaries().len());
    }
    let sandbox = Arc::new(Sandbox::new(&cfg.sandbox_dir, cfg.nas_roots.clone())?);
    let tasks = TaskManager::new(cfg.agent.max_parallel);
    let state = AppState {
        db: pool,
        http,
        cfg: cfg.clone(),
        submissions: SubmissionLimiter::default(),
        tasks,
        skills: Arc::new(skills),
        sandbox,
    };
    if !cfg.agent_ready() {
        tracing::warn!(
            "Agent 运行时尚未完整配置（runtime={}）；任务会以明确错误失败",
            cfg.agent.runtime.as_str()
        );
    }
    quarantine::recover(&state).await?;
    quarantine::scan::start(state.clone()).await?;
    agent::engine::recover(&state).await?;
    worker::start(state.clone());

    let address = format!("{}:{}", cfg.host, cfg.port);
    let listener = tokio::net::TcpListener::bind(&address).await?;
    tracing::info!("服务已启动，监听 {}", address);
    axum::serve(
        listener,
        routes::router(state)
            .layer(TraceLayer::new_for_http())
            .into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await?;
    Ok(())
}

fn prepare_sqlite_parent(database_url: &str) -> Result<(), Box<dyn std::error::Error>> {
    if let Some(path) = database_url.strip_prefix("sqlite:") {
        let path = path.split('?').next().unwrap_or(path);
        if path != ":memory:" && path != "//:memory:" {
            if let Some(parent) = Path::new(path)
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
            {
                std::fs::create_dir_all(parent)?;
            }
        }
    }
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        let _ = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("注册 SIGTERM 处理器失败")
            .recv()
            .await;
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! { _ = ctrl_c => {}, _ = terminate => {} }
}
