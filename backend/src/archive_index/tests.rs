// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::state::test_support;
use axum::{
    body::{to_bytes, Body},
    http::Request,
};
use tower::ServiceExt;

#[tokio::test]
async fn upgrade_existing_v3_database_preserves_reviews_and_isolates_legacy_posts() {
    use sqlx::migrate::Migrator;
    let all = sqlx::migrate!("./migrations");
    let old = Migrator {
        migrations: all.iter().take(3).cloned().collect::<Vec<_>>().into(),
        ..Migrator::DEFAULT
    };
    let dir = tempfile::tempdir().unwrap();
    let url = format!(
        "sqlite:{}?mode=rwc",
        dir.path().join("existing.db").display()
    );
    let db = SqlitePool::connect(&url).await.unwrap();
    old.run(&db).await.unwrap();
    sqlx::raw_sql(r#"
        INSERT INTO sources(id,name,kind,config_json,enabled) VALUES('s','旧频道','telegram','{"import_only":true}',0);
        INSERT INTO evidence(id,source_id,external_id,url,title,content_hash) VALUES('e','s','1','https://t.me/example/1','旧消息','h');
        INSERT INTO evidence_revisions(id,evidence_id,revision,title,content_hash) VALUES('r','e',1,'旧消息','h');
        INSERT INTO works(id,original_title) VALUES ('w','旧作品');
        INSERT INTO patch_projects(id,work_id,canonical_name,status) VALUES ('p','w','已有项目','approved'),('old',NULL,'旧导入','archived');
        INSERT INTO patch_versions(id,project_id,source_url,content_hash,evidence_id) VALUES ('v','p','https://example.org/1','1',NULL),('v2','p','https://example.org/2','2',NULL),('v3','old','https://example.org/3','3','e');
        INSERT INTO telegram_publications(id,patch_version_id,chat_id,preview_text,state,response_json) VALUES('pub','v3','@example','旧消息','published','{"imported":true}');
        INSERT INTO agent_tasks(id,kind,goal,state) VALUES('t','manual','审核旧版','waiting_review');
        INSERT INTO agent_reviews(id,task_id,plan_json) VALUES('a','t','{"version_id":"v2","project_id":"p","work_id":"w","archive_ids":[],"normalized":{}}');
    "#).execute(&db).await.unwrap();
    db.close().await;
    let db = SqlitePool::connect(&url).await.unwrap();
    all.run(&db).await.unwrap();
    all.run(&db).await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT id FROM patch_versions WHERE visible=1")
            .fetch_all(&db)
            .await
            .unwrap(),
        ["v"]
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT links_json FROM telegram_history")
            .fetch_one(&db)
            .await
            .unwrap(),
        r#"["https://example.org/3"]"#
    );
    let mut env = test_support::env(None).await;
    env.state.db = db.clone();
    crate::agent::review::decide(
        &env.state,
        "a",
        true,
        crate::models::ReviewDecisionInput {
            reviewer: None,
            instructions: None,
            corrections: json!({}),
        },
    )
    .await
    .unwrap_err();
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM patch_versions WHERE visible=1")
            .fetch_one(&db)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM telegram_publications")
            .fetch_one(&db)
            .await
            .unwrap(),
        1
    );
    assert!(sqlx::query("PRAGMA foreign_key_check")
        .fetch_all(&db)
        .await
        .unwrap()
        .is_empty());
}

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
async fn same_work_and_credit_only_suggest_duplicates_and_volumes_are_separate() {
    let env = test_support::env(None).await;
    let db = &env.state.db;
    let base = "[厂牌][20100102]作品[v12][Windows][甲组&V1.2][20240229][CHS]";
    let list = |content: String| Import {
        dry_run: Some(false),
        lists: vec![Input {
            source: "批次/Filelist.txt".into(),
            batch: "旧版".into(),
            content,
        }],
    };
    ingest(
        db,
        list(format!(
            "{base}.part1.rar\n{base}.part2.rar\n未知目录\n未知目录\\a.txt"
        )),
    )
    .await
    .unwrap();
    let similar = || {
        search(
            db,
            Search {
                filter: Some("similar".into()),
                ..Default::default()
            },
        )
    };
    assert_eq!(similar().await.unwrap()["total"], 0);
    let update = ingest(db, list(format!("{}.zip", base.replace("V1.2", "V1.3"))))
        .await
        .unwrap();
    assert_eq!(update["inserted"], 1);
    assert_eq!(similar().await.unwrap()["total"], 3);
    assert_eq!(
        search(
            db,
            Search {
                filter: Some("auxiliary".into()),
                ..Default::default()
            }
        )
        .await
        .unwrap()["total"],
        2
    );
    assert_eq!(
        search(
            db,
            Search {
                filter: Some("duplicates".into()),
                ..Default::default()
            }
        )
        .await
        .unwrap()["total"],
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
