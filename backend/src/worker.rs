// SPDX-License-Identifier: MPL-2.0
// License terms: https://www.mozilla.org/MPL/2.0/

use crate::{pipeline, state::AppState};
use sqlx::Row;
use std::time::Duration;

pub fn start(state: AppState) {
    tokio::spawn(async move {
        let period = state.cfg.poll_interval;
        let mut timer = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
        loop {
            timer.tick().await;
            let rows = match sqlx::query("SELECT id FROM sources WHERE enabled=1 AND kind IN ('github_releases','rss','atom') ORDER BY created_at")
                .fetch_all(&state.db).await {
                Ok(rows) => rows,
                Err(_) => {
                    tracing::error!("定时任务无法读取数据源列表");
                    continue;
                }
            };
            for row in rows {
                let source_id: String = row.get("id");
                if let Err(error) = pipeline::poll_source(&state, &source_id).await {
                    tracing::warn!(source_id = %source_id, error = %error, "数据源采集失败");
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        }
    });
}
