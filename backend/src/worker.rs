// SPDX-License-Identifier: MPL-2.0
// License terms: https://www.mozilla.org/MPL/2.0/

//! 定时来源轮询。发现新证据时创建 Agent 任务，由 Agent 自主决定后续工具路径。
//! 这里不执行任何固定的“识别流水线”。

use crate::{pipeline, state::AppState};
use sqlx::Row;
use tracing::{info, warn};

pub fn start(state: AppState) {
    tokio::spawn(async move {
        loop {
            tick(&state).await;
            tokio::time::sleep(state.cfg.poll_interval).await;
        }
    });
}

async fn tick(state: &AppState) {
    let rows = match sqlx::query(
        "SELECT id FROM sources WHERE enabled=1 AND kind IN ('github_releases','rss','atom') ORDER BY COALESCE(last_checked_at,'') ASC LIMIT 50",
    )
    .fetch_all(&state.db)
    .await
    {
        Ok(rows) => rows,
        Err(error) => {
            warn!("读取待轮询数据源失败：{error}");
            return;
        }
    };
    for row in rows {
        let source_id: String = row.get("id");
        match pipeline::poll_source(state, &source_id).await {
            Ok(queued) if queued > 0 => {
                info!(source_id = %source_id, "来源轮询创建了 {queued} 个 Agent 任务")
            }
            Ok(_) => {}
            Err(error) => warn!(source_id = %source_id, "来源轮询失败：{error}"),
        }
    }
}
