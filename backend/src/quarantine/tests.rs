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
    sqlx::query(
        "UPDATE artifacts SET permission='hash',requested=1 WHERE task_id=? AND sha256 IS NOT NULL",
    )
    .bind(task)
    .execute(&s.db)
    .await
    .unwrap();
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
    assert!(identify::safe_entry_path(
        "[测试]作品：新篇＊第7／9话？.rar"
    ));
    assert!(identify::safe_entry_path(&format!(
        "{}.txt",
        "漢".repeat(96)
    )));
    for name in [
        "/a",
        "a/../b",
        "Ｃ：/b",
        "．．／b",
        "Ｃ：file.txt",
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

#[test]
fn credential_redaction_and_static_pe() {
    let mut obj = json!({"credential":"must-hide","nested":["解压密码：\nmust-hide\n保留证据", "passphrase: must-hide"]});
    crate::tools::redact_text(&mut obj);
    assert!(!obj.to_string().contains("must-hide"));
    assert!(obj.to_string().contains("保留证据"));
    let (_, m, _) = identify::classify("password.txt", b"must-hide", 9);
    assert!(m["text"].is_null());
    let mut b = vec![0; 512];
    b[..2].copy_from_slice(b"MZ");
    b[60] = 64;
    b[64..68].copy_from_slice(b"PE\0\0");
    b[68..70].copy_from_slice(&0x8664_u16.to_le_bytes());
    b[87] = 0x20;
    b[88..90].copy_from_slice(&0x20b_u16.to_le_bytes());
    b[256..266].copy_from_slice(b"Inno Setup");
    let (kind, m, active) = identify::classify("test.dat", &b, 512);
    assert_eq!(kind, "dll");
    assert!(active);
    assert_eq!(m["pe"]["architecture"], "x64");
    assert_eq!(m["pe"]["installer_hint"], "Inno Setup");
    for enc in [encoding_rs::GBK, encoding_rs::SHIFT_JIS, encoding_rs::BIG5] {
        let (bytes, _, _) = enc.encode("漢字漢字");
        let (_, m, _) = identify::classify("README.txt", &bytes, bytes.len() as u64);
        assert!(m["text"]["encoding"].is_string());
    }
}

#[tokio::test]
async fn execution_fences_and_volume_gate() {
    use std::io::Write;
    let env = test_support::env(None).await;
    let s = &env.state;
    let t = task(s).await;
    let mut z = zip::ZipWriter::new(std::io::Cursor::new(vec![]));
    z.start_file("patch.xp3", zip::write::SimpleFileOptions::default())
        .unwrap();
    z.write_all(b"synthetic").unwrap();
    let bytes = z.finish().unwrap().into_inner();
    let a = upload(s, &t, "test.zip.001", bytes[..40].to_vec()).await;
    let b = upload(s, &t, "test.zip.002", bytes[40..].to_vec()).await;
    inspect(s, &t, json!([a["id"], b["id"]]), "").await.unwrap();
    clean_fixture(s, &t).await;
    let mut db = s.db.acquire().await.unwrap();
    let mut roots = vec![serde_json::from_value(a).unwrap()];
    assert!(super::gate::check(s, &mut db, &t, &mut roots)
        .await
        .unwrap_err()
        .to_string()
        .contains("整组"));
    roots.push(serde_json::from_value(b).unwrap());
    super::gate::check(s, &mut db, &t, &mut roots)
        .await
        .unwrap();
    let inside: String = sqlx::query_scalar("SELECT storage_path FROM artifacts WHERE depth=1")
        .fetch_one(&mut *db)
        .await
        .unwrap();
    let path = s.sandbox.root().join(inside);
    std::fs::remove_file(&path).unwrap();
    std::os::unix::fs::symlink("/etc/hosts", path).unwrap();
    assert!(super::gate::check(s, &mut db, &t, &mut roots)
        .await
        .is_err());
}
