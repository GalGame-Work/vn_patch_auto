// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::state::test_support;
use axum::{
    body::{to_bytes, Body},
    http::Request,
};
use tower::ServiceExt;

fn sample(dry: bool) -> Import {
    let content="\u{feff}目录\\[牌][20200202]作品[v1&v2][Windows][某组&V1.0][20210101][CHS].part1.rar\r\n\r\n增量.rar\n删除旧文件\\delete_old.py\n";
    Import {
        dry_run: Some(dry),
        lists: ["增量2", "增量3"]
            .map(|batch| Input {
                source: format!("{batch}/Filelist.txt"),
                batch: batch.into(),
                content: content.into(),
            })
            .into(),
    }
}

#[tokio::test]
async fn atomic_import_is_repeatable_and_preserves_provenance() {
    let env = test_support::env(None).await;
    let db = &env.state.db;
    let preview = ingest(db, sample(true)).await.unwrap();
    assert_eq!(preview["stats"]["records"], 6);
    assert_eq!(preview["unique_names"]["archives"], 2);
    assert_eq!(preview["lists"][0]["issues"][0]["line_no"], 3);
    sqlx::query("CREATE TRIGGER interrupt BEFORE INSERT ON history_entries WHEN new.line_no=3 BEGIN SELECT RAISE(ABORT,'interrupted'); END").execute(db).await.unwrap();
    assert!(ingest(db, sample(false)).await.is_err());
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM history_lists")
            .fetch_one(db)
            .await
            .unwrap(),
        0
    );
    sqlx::query("DROP TRIGGER interrupt")
        .execute(db)
        .await
        .unwrap();
    let (a, b) = tokio::join!(ingest(db, sample(false)), ingest(db, sample(false)));
    assert_eq!(
        a.unwrap()["inserted"].as_i64().unwrap() + b.unwrap()["inserted"].as_i64().unwrap(),
        6
    );
    let data = search(
        db,
        Search {
            vndb_id: Some("v2".into()),
            version: Some("v1.0".into()),
            filter: Some("duplicates".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(data["total"], 2);
    assert_ne!(data["items"][0]["source"], data["items"][1]["source"]);
    assert_eq!(data["items"][0]["volume_no"], 1);
    assert_eq!(data["items"][0]["evidence"], "list_only");
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM archives")
            .fetch_one(db)
            .await
            .unwrap(),
        0
    );
}

#[tokio::test]
async fn history_tool_uses_same_gateway_for_native_and_mcp() {
    let env = test_support::env(None).await;
    let state = &env.state;
    ingest(&state.db, sample(false)).await.unwrap();
    sqlx::query("INSERT INTO agent_tasks(id,kind,goal,state,run_id) VALUES('t','test','测试','running','run')").execute(&state.db).await.unwrap();
    let gw = crate::tools::ToolGateway {
        state,
        task_id: "t",
        run_id: "run",
        profile: crate::tools::PermissionProfile::ingest(),
        cancel: None,
    };
    let native = gw.invoke("history.search", json!({"vndb_id":"v1"})).await;
    assert!(native.ok);
    assert_eq!(native.data["total"], 2);
    let router = crate::routes::router(state.clone());
    let unauthorized = router
        .clone()
        .oneshot(
            Request::get("/api/history/entries")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unauthorized.status(), 401);
    for (run, allowed) in [("expired", false), ("run", true)] {
        let response=router.clone().oneshot(Request::post("/api/mcp/t").header("Authorization","Bearer test-mcp-token").header("X-Run-Id",run).body(Body::from(json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"history.search","arguments":{"vndb_id":"v1"}}}).to_string())).unwrap()).await.unwrap();
        let payload: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 100000).await.unwrap()).unwrap();
        assert_eq!(payload["result"]["isError"], !allowed);
        if allowed {
            assert_eq!(payload["result"]["structuredContent"]["data"], native.data);
        }
    }
}
