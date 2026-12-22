// SPDX-License-Identifier: MPL-2.0
use super::{identify, scan, storage, volumes};
use crate::{
    state::{test_support, AppState},
    tools::new_id,
};
use axum::body::Body;
use serde_json::{json, Value};

pub async fn upload(s: &AppState, task: &str, name: &str, data: Vec<u8>) -> Value {
    storage::start(
        s,
        task,
        None,
        "local",
        json!({"name":name,"size":data.len(),"patch_test":true}),
        Some(Body::from(data)),
        Default::default(),
    )
    .await
    .unwrap()
    .1
    .await
    .unwrap()
    .unwrap()
}
pub async fn inspect(
    s: &AppState,
    task: &str,
    ids: Value,
    password: &str,
) -> anyhow::Result<Value> {
    storage::start(
        s,
        task,
        None,
        "inspect",
        json!({"ids":ids}),
        None,
        password.to_owned().into(),
    )
    .await?
    .1
    .await?
}
pub async fn clean_fixture(s: &AppState, task: &str) {
    for (id, h) in sqlx::query_as::<_, (String, String)>(
        "SELECT id,sha256 FROM artifacts WHERE task_id=? AND sha256 IS NOT NULL",
    )
    .bind(task)
    .fetch_all(&s.db)
    .await
    .unwrap()
    {
        let report=sqlx::query("INSERT INTO scan_reports(provider,sha256,verdict,raw,expires) VALUES('vt',?,'no_detection',json_object('sha256',?),unixepoch()+3600)").bind(&h).bind(&h).execute(&s.db).await.unwrap().last_insert_rowid();
        sqlx::query("INSERT OR REPLACE INTO scan_jobs(provider,sha256,artifact_id,state,stage,report_id) VALUES('vt',?,?,'done','lookup',?)").bind(&h).bind(&id).bind(report).execute(&s.db).await.unwrap();
    }
}
pub async fn task(s: &AppState) -> String {
    let task = new_id();
    sqlx::query("INSERT INTO agent_tasks(id,kind,goal,state) VALUES(?,'test','fixture','paused')")
        .bind(&task)
        .execute(&s.db)
        .await
        .unwrap();
    task
}

#[tokio::test]
async fn isolated_files_limits_and_unconfigured_scanner() {
    let mut env = test_support::env(None).await;
    let s = &mut env.state;
    let t = task(s).await;
    let other = task(s).await;
    let x = upload(s, &t, "patch.xp3", vec![1; 50]).await;
    let id = x["id"].as_str().unwrap();
    assert!(storage::Object::find(s, &other, id).await.is_err());
    assert!(inspect(s, &other, json!([id]), "").await.is_err());
    assert_eq!(
        scan::request(s, id, None).await.unwrap()["state"],
        "authorization_required"
    );
    assert_eq!(
        scan::decide(
            s,
            id,
            &json!({"action":"hash","sha256":x["sha256"],"reason":"test"})
        )
        .await
        .unwrap()["state"],
        "unconfigured"
    );
    assert!(scan::decide(
        s,
        id,
        &json!({"action":"public","sha256":x["sha256"],"reason":"test"})
    )
    .await
    .is_err());
    for i in 0..3 {
        s.cfg.limits = Default::default();
        match i {
            0 => s.cfg.limits.file = 9,
            1 => s.cfg.limits.task = 51,
            _ => s.cfg.limits.total = 51,
        };
        let (job, handle) = storage::start(
            s,
            &t,
            None,
            "local",
            json!({"name":"x.bin","size":10}),
            Some(Body::from(vec![0; 10])),
            Default::default(),
        )
        .await
        .unwrap();
        assert!(handle.await.unwrap().is_err());
        assert!(!s
            .sandbox
            .root()
            .join("objects-v2")
            .join(&t)
            .join(job)
            .exists());
    }
}
#[test]
fn paths_types_and_volumes() {
    for name in [
        "/a",
        "a/../b",
        "Ｃ：/b",
        "a//c",
        "a/CON.exe",
        "a．",
        "a\\b",
        "a/.",
        "a. ",
        "x\0y",
        "x/..",
        "a:b",
        "\\\\server",
    ] {
        assert!(!identify::safe_entry_path(name), "{name}");
    }
    for (file, n) in [
        ("a.part001.rar", 1),
        ("a.r00", 2),
        ("a.7z.003", 3),
        ("a.z01", 1),
    ] {
        assert_eq!(volumes::volume(file).unwrap().index, n);
    }
    for (file, magic, kind, active) in [
        ("x.dat", &b"MZ"[..], "exe", true),
        ("a.xp3", b"", "kirikiri_xp3", false),
        ("a.txt", b"#!", "script", true),
        ("x.rpyc", b"", "renpy", true),
        ("x.log", b"MZ----PK\x03\x04", "sfx", true),
    ] {
        let (k, _, a) = identify::classify(file, magic, magic.len() as u64);
        assert_eq!((k.as_str(), a), (kind, active));
    }
}
