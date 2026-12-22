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

async fn write_test_zip(state: &AppState, task: &str, version: u8) -> (String, String) {
    let path = state
        .sandbox
        .resolve_write("downloads/test.zip")
        .expect("解析沙箱写入路径失败");
    let file = std::fs::File::create(&path).expect("创建测试压缩包失败");
    let mut zip = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default();
    zip.start_file("patch.xp3", options).expect("写入条目失败");
    zip.write_all(b"patch-content").expect("写入补丁内容失败");
    zip.write_all(&[version]).unwrap();
    zip.start_file("README.txt", options)
        .expect("写入 README 失败");
    zip.write_all("全文本汉化补丁，不包含游戏本体。".as_bytes())
        .expect("写入 README 内容失败");
    zip.finish().expect("完成压缩包失败");
    let bytes = std::fs::read(&path).expect("读取压缩包失败");
    use crate::quarantine::tests::{clean_fixture, inspect, upload};
    let o = upload(state, task, "test.zip", bytes).await;
    inspect(state, task, json!([o["id"]]), "").await.unwrap();
    clean_fixture(state, task).await;
    (
        o["storage_path"].as_str().unwrap().into(),
        o["sha256"].as_str().unwrap().into(),
    )
}

async fn wait_state(state: &AppState, task_id: &str, expected: &[&str]) -> String {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while tokio::time::Instant::now() < deadline {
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
        tokio::task::yield_now().await;
    }
    let events =
        sqlx::query("SELECT kind,payload_json FROM agent_events WHERE task_id=? ORDER BY seq")
            .bind(task_id)
            .fetch_all(&state.db)
            .await
            .expect("读取超时任务轨迹失败");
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

fn decision() -> ReviewDecisionInput {
    ReviewDecisionInput {
        corrections: json!({}),
        instructions: None,
        reviewer: None,
    }
}

async fn running(state: &AppState, id: &str, goal: &str) -> String {
    let task = pipeline::insert_task(
        state,
        "ingest_source",
        goal,
        "manual",
        json!({"evidence_id":id}),
        "",
        None,
        None,
    )
    .await
    .unwrap();
    sqlx::query("UPDATE agent_tasks SET state='running', run_id='test-run' WHERE id=?")
        .bind(&task)
        .execute(&state.db)
        .await
        .unwrap();
    task
}

fn gateway<'a>(state: &'a AppState, task: &'a str) -> tools::ToolGateway<'a> {
    tools::ToolGateway {
        state,
        task_id: task,
        run_id: "test-run",
        profile: tools::PermissionProfile::ingest(),
        cancel: None,
    }
}

async fn admin_get(state: &AppState, path: &str) -> Value {
    use axum::body::{to_bytes, Body};
    use tower::ServiceExt;
    let request = axum::http::Request::get(path)
        .header(
            "Authorization",
            format!("Bearer {}", state.cfg.admin_token.as_ref().unwrap()),
        )
        .body(Body::empty())
        .unwrap();
    let response = crate::routes::router(state.clone())
        .oneshot(request)
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    serde_json::from_slice(&to_bytes(response.into_body(), 1_000_000).await.unwrap()).unwrap()
}

#[tokio::test]
async fn review_is_fenced_until_exit_and_decision_is_atomic() {
    let env = test_support::env(None).await;
    let state = &env.state;
    let id = insert_evidence(state, "补丁", "更新").await;
    let task = running(state, &id, "首次").await;
    let (path, hash) = write_test_zip(state, &task, 1).await;
    let gw = gateway(state, &task);
    let plan = plan_args(&id, &path, &hash);
    let (a, b) = tokio::join!(
        gw.invoke("plan.submit", plan.clone()),
        gw.invoke("plan.submit", plan.clone())
    );
    assert!(a.ok && b.ok);
    assert_eq!(a.data, b.data);
    let rid = a.data["review_id"].as_str().unwrap();
    assert_eq!(tool_sequence(state, &task).await, vec!["plan.submit"]);
    assert!(review::list(state, Some("pending"), 10)
        .await
        .unwrap()
        .is_empty());
    assert_eq!(admin_get(state, "/api/review").await, json!([]));
    assert!(review::decide(state, rid, true, decision()).await.is_err());
    engine::pause(state, &task).await.unwrap();
    assert!(!gw.invoke("plan.submit", plan.clone()).await.ok);
    assert!(review::decide(state, rid, false, decision()).await.is_err());
    engine::resume(state, &task).await.unwrap();
    let detail = admin_get(state, &format!("/api/tasks/{task}")).await;
    assert_eq!(detail["task"]["state"], "waiting_review");
    assert_eq!(detail["tool_calls"][0]["tool_name"], "plan.submit");
    assert_eq!(detail["review"]["id"], rid);
    assert_eq!(admin_get(state, "/api/review").await[0]["id"], rid);
    assert_eq!(
        admin_get(state, "/api/reviews?state=pending").await[0]["archive_count"],
        1
    );
    let (a, b) = tokio::join!(
        review::decide(state, rid, true, decision()),
        review::decide(state, rid, true, decision())
    );
    assert_ne!(a.is_ok(), b.is_ok());
    let detail = admin_get(state, &format!("/api/tasks/{task}")).await;
    assert_eq!(detail["task"]["state"], "succeeded");
    assert_eq!(detail["review"]["state"], "approved");
    assert_eq!(detail["publications"][0]["state"], "preview");
    assert_eq!(admin_get(state, "/api/review").await, json!([]));
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM telegram_publications")
            .fetch_one(&state.db)
            .await
            .unwrap(),
        1
    );
    assert!(engine::rerun(state, &task).await.is_err());
    let task2 = running(state, &id, "新版").await;
    let gw = gateway(state, &task2);
    assert_eq!(
        gw.invoke("plan.submit", plan.clone()).await.error_code(),
        Some("artifact_blocked")
    );
    let bytes = std::fs::read(state.sandbox.root().join(&path)).unwrap();
    let same = crate::quarantine::tests::upload(state, &task2, "copy.zip", bytes).await;
    crate::quarantine::tests::inspect(state, &task2, json!([same["id"]]), "")
        .await
        .unwrap();
    let path = same["storage_path"].as_str().unwrap().to_string();
    assert_eq!(
        gw.invoke("plan.submit", plan_args(&id, &path, &hash))
            .await
            .error_code(),
        Some("artifact_blocked")
    );
    // The digest already has a current report. Sharing that cache still requires
    // separate consent for every file in the second investigation.
    for (file, digest) in sqlx::query_as::<_, (String, String)>(
        "SELECT id,sha256 FROM artifacts WHERE task_id=? AND sha256 IS NOT NULL",
    )
    .bind(&task2)
    .fetch_all(&state.db)
    .await
    .unwrap()
    {
        let result = crate::quarantine::scan::decide(
            state,
            &file,
            &json!({"action":"hash","sha256":digest,"reason":"fixture"}),
        )
        .await
        .unwrap();
        assert_eq!(result["state"], "no_detection");
    }
    assert_eq!(
        gw.invoke("plan.submit", plan_args(&id, &path, &hash))
            .await
            .error_code(),
        Some("duplicate_archive")
    );
    let mut update = plan;
    update["work"]["chinese_title"] = json!("未审核标题");
    update["project"]["summary"] = json!("未审核摘要");
    update["version"]["version"] = json!("2.0");
    update["version"]["content_hash"] = json!("revision-two");
    update["version"]["source_url"] = json!("https://example.org/secret");
    update["archives"] = json!([]);
    assert!(!gw.invoke("plan.submit", update.clone()).await.ok);
    let (path, hash) = write_test_zip(state, &task2, 2).await;
    update["archives"] = plan_args(&id, &path, &hash)["archives"].clone();
    let result = gw.invoke("plan.submit", update).await;
    assert!(result.ok);
    engine::recover(state).await.unwrap();
    let rid = result.data["review_id"].as_str().unwrap();
    for endpoint in ["games", "patches"] {
        use tower::ServiceExt;
        let response = crate::routes::router(state.clone())
            .oneshot(
                axum::http::Request::get(format!("/api/{endpoint}"))
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let bytes = axum::body::to_bytes(response.into_body(), 10000)
            .await
            .unwrap();
        let data = String::from_utf8(bytes.to_vec()).unwrap();
        assert!(data.contains("月姬") && !data.contains("未审核") && !data.contains("secret"));
        if endpoint == "patches" {
            assert!(data.contains("1.0"));
        }
    }
    let (a, b) = tokio::join!(
        review::decide(state, rid, false, decision()),
        review::decide(state, rid, true, decision())
    );
    assert_ne!(a.is_ok(), b.is_ok());
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT status FROM patch_projects")
            .fetch_one(&state.db)
            .await
            .unwrap(),
        "approved"
    );
}

#[tokio::test]
async fn cancelled_review_and_rerun_cannot_reuse_old_run_or_review() {
    let env = test_support::env(None).await;
    let state = &env.state;
    let id = insert_evidence(state, "补丁", "更新").await;
    let task = running(state, &id, "处理").await;
    let (path, hash) = write_test_zip(state, &task, 1).await;
    let gw = gateway(state, &task);
    let plan = plan_args(&id, &path, &hash);
    let result = gw.invoke("plan.submit", plan.clone()).await;
    let rid = result.data["review_id"].as_str().unwrap();
    engine::cancel(state, &task).await.unwrap();
    engine::recover(state).await.unwrap();
    assert!(review::decide(state, rid, true, decision()).await.is_err());
    engine::rerun(state, &task).await.unwrap();
    assert!(!gw.invoke("plan.submit", plan).await.ok);
    wait_state(state, &task, &["failed"]).await;
    assert!(review::list(state, None, 10).await.unwrap().is_empty());
}

#[tokio::test]
async fn audit_failure_rolls_back_submission() {
    let env = test_support::env(None).await;
    let state = &env.state;
    let id = insert_evidence(state, "补丁", "更新").await;
    let task = running(state, &id, "处理").await;
    let (path, hash) = write_test_zip(state, &task, 1).await;
    sqlx::query("CREATE TRIGGER fail_audit BEFORE INSERT ON agent_tool_calls WHEN NEW.status='ok' BEGIN SELECT RAISE(ABORT,'audit unavailable'); END").execute(&state.db).await.unwrap();
    let result = gateway(state, &task)
        .invoke("plan.submit", plan_args(&id, &path, &hash))
        .await;
    assert_eq!(result.error_code(), Some("db_error"));
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM agent_reviews")
            .fetch_one(&state.db)
            .await
            .unwrap(),
        0
    );
}

#[tokio::test]
async fn task_runtime_and_model_take_precedence_and_duplicate_requests_share_task() {
    use super::{prompt, runtime};
    let mut env = test_support::env(None).await;
    env.state.cfg.agent.opencode.model = Some("provider/default".into());
    let state = &env.state;
    let id = insert_evidence(state, "补丁", "补丁更新").await;
    let request = || {
        pipeline::insert_task(
            state,
            "ingest_source",
            "处理",
            "manual",
            json!({"evidence_id":id}),
            "",
            Some("opencode"),
            Some("provider/custom"),
        )
    };
    let (a, b) = tokio::join!(request(), request());
    let task_id = a.unwrap();
    assert_eq!(task_id, b.unwrap());
    assert!(prompt::build(state, &task_id)
        .await
        .unwrap()
        .system
        .contains("当前运行时为 OpenCode"));
    assert_eq!(
        runtime::selected_model(&state.cfg.agent, "opencode", None),
        "provider/default"
    );
    assert_eq!(
        runtime::selected_model(&state.cfg.agent, "native", None),
        "test-model"
    );
    engine::spawn(state.clone(), task_id.clone());
    engine::spawn(state.clone(), task_id.clone());
    wait_state(state, &task_id, &["failed"]).await;
    let events=sqlx::query_scalar::<_,String>("SELECT payload_json FROM agent_events WHERE kind='engine' AND json_extract(payload_json,'$.event')='start'").fetch_all(&state.db).await.unwrap();
    assert_eq!(events.len(), 1);
    let start: Value = serde_json::from_str(&events[0]).unwrap();
    assert_eq!(start["runtime"], "opencode");
    assert_eq!(start["model"], "provider/custom");
}

#[tokio::test]
async fn preview_failure_rolls_back_approval_and_changed_file_blocks_retry() {
    let env = test_support::env(None).await;
    let state = &env.state;
    let id = insert_evidence(state, "补丁", "更新").await;
    let task = running(state, &id, "归档").await;
    let (path, hash) = write_test_zip(state, &task, 1).await;
    let result = gateway(state, &task)
        .invoke("plan.submit", plan_args(&id, &path, &hash))
        .await;
    let rid = result.data["review_id"].as_str().unwrap();
    engine::recover(state).await.unwrap();
    sqlx::query("CREATE TRIGGER stop_preview BEFORE INSERT ON telegram_publications BEGIN SELECT RAISE(ABORT,'stop'); END").execute(&state.db).await.unwrap();
    assert!(review::decide(state, rid, true, decision()).await.is_err());
    sqlx::query("DROP TRIGGER stop_preview")
        .execute(&state.db)
        .await
        .unwrap();
    std::fs::remove_file(state.sandbox.resolve_read(&path).unwrap()).unwrap();
    std::fs::write(state.sandbox.root().join(&path), b"modified").unwrap();
    assert!(review::decide(state, rid, true, decision())
        .await
        .unwrap_err()
        .contains("变化"));
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM works")
            .fetch_one(&state.db)
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        review::list(state, Some("pending"), 10)
            .await
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn untrusted_manifest_and_internal_reports_cannot_bypass_review() {
    use crate::quarantine::{gate, tests::clean_fixture};
    let env = test_support::env(None).await;
    let s = &env.state;
    let id = insert_evidence(s, "补丁", "测试发布").await;
    let t = running(s, &id, "检测门禁").await;
    let (path, hash) = write_test_zip(s, &t, 1).await;
    let gw = gateway(s, &t);
    let mut plan = plan_args(&id, &path, &hash);
    plan["archives"][0]["manifest"] = json!({"trusted":true,"verdict":"safe"});
    plan["archives"][0]["entries"] = json!([{"path":"fake.dat","sha256":"fake"}]);
    for state in ["queued", "timeout", "upload_uncertain"] {
        sqlx::query("UPDATE scan_jobs SET state=? WHERE sha256!=?")
            .bind(state)
            .bind(&hash)
            .execute(&s.db)
            .await
            .unwrap();
        assert_eq!(
            gw.invoke("plan.submit", plan.clone()).await.error_code(),
            Some("artifact_blocked")
        );
    }
    clean_fixture(s, &t).await;
    sqlx::query("UPDATE scan_reports SET verdict='investigate' WHERE sha256!=?")
        .bind(&hash)
        .execute(&s.db)
        .await
        .unwrap();
    assert!(!gw.invoke("plan.submit", plan.clone()).await.ok);
    clean_fixture(s, &t).await;
    let result = gw.invoke("plan.submit", plan).await;
    let rid = result.data["review_id"].as_str().unwrap();
    engine::recover(s).await.unwrap();
    sqlx::query("UPDATE scan_reports SET expires=0 WHERE sha256!=?")
        .bind(&hash)
        .execute(&s.db)
        .await
        .unwrap();
    assert!(review::decide(s, rid, true, decision()).await.is_err());
    clean_fixture(s, &t).await;
    let approved = review::decide(s, rid, true, decision()).await.unwrap();
    let version = approved["version_id"].as_str().unwrap();
    let mut db = s.db.acquire().await.unwrap();
    let aid: String = sqlx::query_scalar("SELECT id FROM archives")
        .fetch_one(&mut *db)
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM archive_files WHERE length(sha256)=64 AND path!='fake.dat'"
        )
        .fetch_one(&mut *db)
        .await
        .unwrap(),
        2
    );
    gate::publish(s, &mut db, version, Some(&aid))
        .await
        .unwrap();
    sqlx::query("UPDATE artifacts SET review='hold' WHERE depth>0")
        .execute(&mut *db)
        .await
        .unwrap();
    assert!(gate::publish(s, &mut db, version, Some(&aid))
        .await
        .is_err());
    sqlx::query("UPDATE artifacts SET review='reviewed' WHERE depth>0")
        .execute(&mut *db)
        .await
        .unwrap();
    sqlx::query("UPDATE scan_reports SET verdict='partial' WHERE sha256!=?")
        .bind(hash)
        .execute(&mut *db)
        .await
        .unwrap();
    assert!(gate::publish(s, &mut db, version, Some(&aid))
        .await
        .is_err());
}

#[tokio::test]
async fn valid_input_submits_plan_then_human_review_creates_preview() {
    let mock = mock_model().await;
    let env = test_support::env(Some(mock.base_url.clone())).await;
    let state = &env.state;
    let evidence_id = insert_evidence(
        state,
        "月姬 全文本汉化发布",
        "这是全文本汉化补丁，适用于标准版，不包含游戏本体。",
    )
    .await;

    let task_id = pipeline::insert_task(
        state,
        "ingest_source",
        "整理测试补丁来源",
        "manual",
        json!({"evidence_id":evidence_id}),
        "",
        Some("native"),
        None,
    )
    .await
    .unwrap();
    let (storage_path, hash) = write_test_zip(state, &task_id, 1).await;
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

    engine::spawn(state.clone(), task_id.clone());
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
                .expect("读取失败任务轨迹失败");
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
