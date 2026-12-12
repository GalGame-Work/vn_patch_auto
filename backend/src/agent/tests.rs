// SPDX-License-Identifier: MPL-2.0
// License terms: https://www.mozilla.org/MPL/2.0/

//! 引擎级集成测试：用本地 mock 模型服务验证
//! “输入不同 → 工具路径不同”，并跑通归档提交、人工审核与发布预览。

use super::{engine, review};
use crate::{models::ReviewDecisionInput, pipeline, state::test_support, state::AppState, tools};
use axum::{extract::State, routing::post, Json, Router};
use serde_json::{json, Value};
use sqlx::Row;
use std::{
    collections::VecDeque,
    io::Write,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::task::JoinHandle;

struct MockModel {
    base_url: String,
    queue: Arc<Mutex<VecDeque<Value>>>,
    _handle: JoinHandle<()>,
}

impl MockModel {
    fn enqueue(&self, reply: Value) {
        self.queue.lock().expect("mock 队列锁失败").push_back(reply);
    }
}

async fn mock_model() -> MockModel {
    let queue = Arc::new(Mutex::new(VecDeque::new()));
    let app = Router::new()
        .route("/v1/chat/completions", post(mock_reply))
        .with_state(queue.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("绑定 mock 模型端口失败");
    let address = listener.local_addr().expect("读取 mock 地址失败");
    let handle = tokio::spawn(async move {
        axum::serve(listener, app).await.expect("mock 服务失败");
    });
    MockModel {
        base_url: format!("http://{address}/v1"),
        queue,
        _handle: handle,
    }
}

async fn mock_reply(
    State(queue): State<Arc<Mutex<VecDeque<Value>>>>,
    Json(_body): Json<Value>,
) -> Json<Value> {
    let reply = queue
        .lock()
        .expect("mock 队列锁失败")
        .pop_front()
        .unwrap_or_else(|| {
            json!({
                "choices": [{"message": {"role":"assistant","content":"完成"}, "finish_reason":"stop"}],
                "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2}
            })
        });
    Json(reply)
}

fn tool_reply(name: &str, arguments: Value) -> Value {
    json!({
        "choices": [{
            "message": {
                "role": "assistant",
                "content": null,
                "tool_calls": [{
                    "id": format!("call_{name}"),
                    "type": "function",
                    "function": { "name": name, "arguments": arguments.to_string() }
                }]
            },
            "finish_reason": "tool_calls"
        }],
        "usage": {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15}
    })
}

fn write_test_zip(state: &AppState) -> (String, String) {
    let path = state
        .sandbox
        .resolve_write("downloads/test.zip")
        .expect("解析沙箱写入路径失败");
    let file = std::fs::File::create(&path).expect("创建测试压缩包失败");
    let mut zip = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default();
    zip.start_file("patch.xp3", options).expect("写入条目失败");
    zip.write_all(b"patch-content").expect("写入补丁内容失败");
    zip.start_file("README.txt", options)
        .expect("写入 README 失败");
    zip.write_all("全文本汉化补丁，不包含游戏本体。".as_bytes())
        .expect("写入 README 内容失败");
    zip.finish().expect("完成压缩包失败");
    let bytes = std::fs::read(&path).expect("读取压缩包失败");
    ("downloads/test.zip".into(), tools::sha256_hex(&bytes))
}

async fn wait_state(state: &AppState, task_id: &str, expected: &[&str]) -> String {
    for _ in 0..400 {
        let value: Option<String> = sqlx::query_scalar("SELECT state FROM agent_tasks WHERE id=?")
            .bind(task_id)
            .fetch_optional(&state.db)
            .await
            .expect("查询任务状态失败");
        if let Some(value) = value {
            if expected.contains(&value.as_str()) {
                return value;
            }
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let events =
        sqlx::query("SELECT kind,payload_json FROM agent_events WHERE task_id=? ORDER BY seq")
            .bind(task_id)
            .fetch_all(&state.db)
            .await
            .unwrap_or_default();
    let trace = events
        .into_iter()
        .map(|row| {
            format!(
                "{} {}",
                row.get::<String, _>("kind"),
                row.get::<String, _>("payload_json")
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    panic!("任务未进入目标状态 {expected:?}；事件轨迹：\n{trace}");
}

async fn tool_sequence(state: &AppState, task_id: &str) -> Vec<String> {
    sqlx::query("SELECT tool_name FROM agent_tool_calls WHERE task_id=? ORDER BY seq")
        .bind(task_id)
        .fetch_all(&state.db)
        .await
        .expect("查询工具调用失败")
        .into_iter()
        .map(|row| row.get::<String, _>("tool_name"))
        .collect()
}

async fn insert_evidence(state: &AppState, title: &str, content: &str) -> String {
    let source_id = pipeline::ensure_source(
        state,
        Some("test-source"),
        "测试来源",
        "github_releases",
        &json!({"repo":"example/repo"}),
        false,
    )
    .await
    .expect("创建测试来源失败");
    pipeline::ingest_evidence(
        state,
        &source_id,
        &format!("test:{}", pipeline::content_hash(title, content)),
        "https://example.org/test-source",
        title,
        content,
    )
    .await
    .expect("写入测试证据失败")
    .id
}

async fn start_task(state: &AppState, evidence_id: &str) -> String {
    let task_id = pipeline::insert_task(
        state,
        "ingest_source",
        "整理测试补丁来源",
        "manual",
        json!({"evidence_id": evidence_id}),
        "",
        Some("native"),
        None,
    )
    .await
    .expect("创建测试任务失败");
    engine::spawn(state.clone(), task_id.clone());
    task_id
}

fn plan_args(evidence_id: &str, storage_path: &str, hash: &str) -> Value {
    json!({
        "evidence_ids": [evidence_id],
        "work": {"original_title": "月姬", "chinese_title": "月姬"},
        "project": {
            "canonical_name": "月姬 全文本汉化",
            "group_name": "测试汉化组",
            "patch_type": "full_text",
            "summary": "测试用全文本汉化补丁"
        },
        "version": {
            "version": "1.0",
            "applies_to": "标准版",
            "source_url": "https://example.org/patch",
            "content_hash": "test-content-hash"
        },
        "archives": [{
            "file_name": "test.zip",
            "sha256": hash,
            "size_bytes": 1,
            "storage_path": storage_path,
            "manifest": {"entries": 2},
            "entries": [{"path": "patch.xp3", "size": 13}]
        }],
        "classification": {
            "is_patch": true,
            "excludes_game_body": true,
            "excludes_trial": true,
            "excludes_ai_only": true,
            "reasoning": "来源与 README 均声明为全文本补丁"
        },
        "confidence": 0.9,
        "notes": "集成测试"
    })
}

#[tokio::test]
async fn valid_input_submits_plan_then_human_review_creates_preview() {
    let mock = mock_model().await;
    let env = test_support::env(Some(mock.base_url.clone())).await;
    let state = &env.state;
    let (storage_path, hash) = write_test_zip(state);
    let evidence_id = insert_evidence(
        state,
        "月姬 全文本汉化发布",
        "这是全文本汉化补丁，适用于标准版，不包含游戏本体。",
    )
    .await;

    mock.enqueue(tool_reply(
        "archive.inspect",
        json!({"path": storage_path, "read_text_files": true}),
    ));
    mock.enqueue(tool_reply(
        "plan.submit",
        plan_args(&evidence_id, &storage_path, &hash),
    ));
    mock.enqueue(tool_reply(
        "agent.finish",
        json!({"status":"needs_review","summary":"已提交归档方案，等待人工审核"}),
    ));

    let task_id = start_task(state, &evidence_id).await;
    let state_name = wait_state(state, &task_id, &["waiting_review", "failed"]).await;
    if state_name != "waiting_review" {
        let error: Option<String> = sqlx::query_scalar("SELECT error FROM agent_tasks WHERE id=?")
            .bind(&task_id)
            .fetch_one(&state.db)
            .await
            .unwrap();
        let events =
            sqlx::query("SELECT kind,payload_json FROM agent_events WHERE task_id=? ORDER BY seq")
                .bind(&task_id)
                .fetch_all(&state.db)
                .await
                .unwrap_or_default();
        let trace = events
            .into_iter()
            .map(|row| {
                format!(
                    "{} {}",
                    row.get::<String, _>("kind"),
                    row.get::<String, _>("payload_json")
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        panic!("任务失败：{:?}\n事件：\n{trace}", error);
    }
    assert_eq!(
        tool_sequence(state, &task_id).await,
        vec!["archive.inspect".to_owned(), "plan.submit".to_owned()]
    );

    let review_id: String = sqlx::query_scalar("SELECT id FROM agent_reviews WHERE task_id=?")
        .bind(&task_id)
        .fetch_one(&state.db)
        .await
        .expect("读取审核单失败");
    let decision = ReviewDecisionInput {
        corrections: json!({"project":{"canonical_name":"月姬 全文本汉化（人工校正）"}}),
        instructions: Some("人工确认命名".into()),
        reviewer: Some("tester".into()),
    };
    let result = review::decide(state, &review_id, true, decision)
        .await
        .expect("审核通过失败");
    assert_eq!(result["approved"], true);
    assert_eq!(result["publication"]["state"], "preview");
    assert!(result["publication"]["text"]
        .as_str()
        .unwrap()
        .contains("月姬"));

    let canonical: String = sqlx::query_scalar("SELECT canonical_name FROM patch_projects LIMIT 1")
        .fetch_one(&state.db)
        .await
        .unwrap();
    assert_eq!(canonical, "月姬 全文本汉化（人工校正）");
    let project_state: String = sqlx::query_scalar("SELECT status FROM patch_projects LIMIT 1")
        .fetch_one(&state.db)
        .await
        .unwrap();
    assert_eq!(project_state, "approved");
    let archive_state: String = sqlx::query_scalar("SELECT state FROM archives LIMIT 1")
        .fetch_one(&state.db)
        .await
        .unwrap();
    assert_eq!(archive_state, "approved");
    let task_state: String = sqlx::query_scalar("SELECT state FROM agent_tasks WHERE id=?")
        .bind(&task_id)
        .fetch_one(&state.db)
        .await
        .unwrap();
    assert_eq!(task_state, "succeeded");

    let publication_id = result["publication"]["id"].as_str().unwrap().to_owned();
    let publish_error = review::publish(state, &publication_id)
        .await
        .expect_err("未配置 Telegram 时不应发送");
    assert!(publish_error.contains("TELEGRAM"));
    let publication_state: String =
        sqlx::query_scalar("SELECT state FROM telegram_publications WHERE id=?")
            .bind(&publication_id)
            .fetch_one(&state.db)
            .await
            .unwrap();
    assert_eq!(publication_state, "preview");
}

#[tokio::test]
async fn trial_input_is_blocked_without_archive_or_plan_tools() {
    let mock = mock_model().await;
    let env = test_support::env(Some(mock.base_url.clone())).await;
    let state = &env.state;
    let evidence_id = insert_evidence(
        state,
        "某作品 体験版 demo",
        "这是体验版，包含游戏本体，不属于汉化补丁归档范围。",
    )
    .await;

    mock.enqueue(tool_reply(
        "patch.classify",
        json!({"title":"某作品 体験版 demo","text":"体验版 demo 游戏本体"}),
    ));
    mock.enqueue(tool_reply(
        "agent.finish",
        json!({"status":"blocked","summary":"体验版包含游戏本体，不在收录范围"}),
    ));

    let task_id = start_task(state, &evidence_id).await;
    let state_name = wait_state(state, &task_id, &["failed"]).await;
    assert_eq!(state_name, "failed");
    assert_eq!(
        tool_sequence(state, &task_id).await,
        vec!["patch.classify".to_owned()]
    );
    let reviews: i64 = sqlx::query_scalar("SELECT count(*) FROM agent_reviews WHERE task_id=?")
        .bind(&task_id)
        .fetch_one(&state.db)
        .await
        .unwrap();
    assert_eq!(reviews, 0, "被阻断的来源不应生成审核单");
    let error: Option<String> = sqlx::query_scalar("SELECT error FROM agent_tasks WHERE id=?")
        .bind(&task_id)
        .fetch_one(&state.db)
        .await
        .unwrap();
    assert!(error.unwrap_or_default().contains("不在收录范围"));
}

#[tokio::test]
async fn text_only_reply_without_finish_is_not_accepted_as_success() {
    let mock = mock_model().await;
    let env = test_support::env(Some(mock.base_url.clone())).await;
    let state = &env.state;
    let evidence_id = insert_evidence(
        state,
        "某作品 汉化补丁",
        "全文本汉化补丁，不包含游戏本体，也不是体验版。",
    )
    .await;
    // mock 默认回复只有文本、没有工具调用；有限次纠正后必须以失败结束，
    // 不能把模型闲聊当成任务完成，也不能生成审核单或归档。
    let task_id = start_task(state, &evidence_id).await;
    let state_name = wait_state(state, &task_id, &["failed"]).await;
    assert_eq!(state_name, "failed");
    let error: Option<String> = sqlx::query_scalar("SELECT error FROM agent_tasks WHERE id=?")
        .bind(&task_id)
        .fetch_one(&state.db)
        .await
        .unwrap();
    assert!(error.unwrap_or_default().contains("missing_finish"));
    let reviews: i64 = sqlx::query_scalar("SELECT count(*) FROM agent_reviews WHERE task_id=?")
        .bind(&task_id)
        .fetch_one(&state.db)
        .await
        .unwrap();
    assert_eq!(reviews, 0, "未提交方案不应生成审核单");
}
