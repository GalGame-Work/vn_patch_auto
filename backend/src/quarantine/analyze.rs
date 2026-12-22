// SPDX-License-Identifier: MPL-2.0
use super::{
    decoder::Request,
    identify::safe_entry_path,
    storage::{Job, Object, Sink},
    volumes::volume,
};
use anyhow::{bail, ensure, Context, Result};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, VecDeque},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::Path,
    process::Stdio,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, Command},
};
use unicode_normalization::UnicodeNormalization;

async fn spawn(dir: &Path, r: &Request, secret: &str) -> Result<Child> {
    let mut cmd = Command::new(std::env::current_exe()?);
    #[cfg(test)]
    cmd.args([
        "--exact",
        "quarantine::decoder::sandbox_child",
        "--ignored",
        "--nocapture",
    ]);
    #[cfg(not(test))]
    cmd.arg("--archive-worker");
    let mut child = cmd
        .env_clear()
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(if r.patcher.is_some() {
            Stdio::null()
        } else {
            Stdio::piped()
        })
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(&serde_json::to_vec(r)?).await?;
    stdin.write_all(b"\n").await?;
    stdin.write_all(secret.as_bytes()).await?;
    Ok(child)
}

fn linked(s: &crate::state::AppState, o: &Object, file: &std::fs::File, path: &Path) -> Result<()> {
    let src = s.sandbox.root().join(o.path.as_ref().context("非文件")?);
    std::fs::hard_link(src, path)?;
    let meta = path.symlink_metadata()?;
    let orig = file.metadata()?;
    ensure!(
        meta.is_file() && meta.dev() == orig.dev() && meta.ino() == orig.ino(),
        "分析文件已替换"
    );
    Ok(())
}

fn safe_name(seen: &mut BTreeMap<String, bool>, path: &str, dir: bool) -> Result<()> {
    ensure!(safe_entry_path(path), "路径不安全");
    let key = path
        .trim_end_matches('/')
        .nfkc()
        .collect::<String>()
        .to_uppercase()
        .to_lowercase();
    ensure!(
        key.match_indices('/')
            .all(|(i, _)| seen.get(&key[..i]) != Some(&false)),
        "目录和文件冲突"
    );
    let prefix = format!("{key}/");
    ensure!(
        dir || !seen
            .range(prefix.clone()..)
            .next()
            .is_some_and(|(k, _)| k.starts_with(&prefix)),
        "目录和文件冲突"
    );
    ensure!(
        seen.insert(key, dir).is_none(),
        "同名、大小写或 Unicode 冲突"
    );
    Ok(())
}

async fn consume(
    j: &mut Job,
    mut pipe: BufReader<tokio::process::ChildStdout>,
    parent: &str,
    depth: usize,
    limit: u64,
    secret: &str,
) -> Result<()> {
    let mut magic = [0; 4];
    for _ in 0..128 {
        magic.rotate_left(1);
        magic[3] = pipe.read_u8().await?;
        if &magic == b"VN2\n" {
            break;
        }
    }
    ensure!(&magic == b"VN2\n", "解码器协议异常");
    let mut seen = BTreeMap::new();
    let mut buf = vec![0; 131072];
    let start = j.progress;
    loop {
        let n = pipe.read_u32().await? as usize;
        if n == 0 {
            break;
        }
        ensure!(
            n <= 16384 && j.objects.len() < j.state.cfg.limits.entries,
            "条目数量或头部超限"
        );
        pipe.read_exact(&mut buf[..n]).await?;
        let (path, dir, encrypted, declared): (String, bool, bool, u64) =
            serde_json::from_slice(&buf[..n])?;
        j.report["listed"] = json!(true);
        if encrypted {
            j.report["encrypted"] = json!(true);
        }
        ensure!(
            secret.is_empty() || !path.contains(secret),
            "条目名称含输入凭据"
        );
        j.report["last_entry"] = json!(path);
        safe_name(&mut seen, &path, dir)?;
        ensure!(
            declared <= j.state.cfg.limits.file
                && declared <= limit.saturating_sub(j.progress - start),
            "单文件或压缩比超限"
        );
        let mut o = Object::file(&path, "archive", Some(parent.into()), depth);
        if dir {
            ensure!(declared == 0 && pipe.read_u32().await? == 0, "目录带有数据");
        } else {
            let mut sink = Sink::open(j, &mut o).await?;
            loop {
                let count = pipe.read_u32().await? as usize;
                if count == 0 {
                    break;
                }
                ensure!(
                    count <= buf.len() && j.progress - start + count as u64 <= limit,
                    "输出量或压缩比超限"
                );
                pipe.read_exact(&mut buf[..count]).await?;
                sink.write(j, &buf[..count]).await?;
            }
            sink.finish(&mut o).await?;
            if !secret.is_empty()
                && o.meta["text"]["preview"]
                    .as_str()
                    .is_some_and(|p| p.contains(secret))
            {
                o.meta["text"] = serde_json::Value::Null;
                o.meta["sensitive"] = json!(true);
            }
            ensure!(o.size == declared, "内容长度不符");
            o.meta["encrypted"] = json!(encrypted);
            j.report["readable"] = json!(true);
        }
        j.metadata_bytes += o.name.len() + serde_json::to_vec(&o.meta)?.len();
        ensure!(j.metadata_bytes <= 64 << 20, "清单元数据总量超限");
        j.objects.push(o);
    }
    Ok(())
}

async fn run(
    j: &mut Job,
    r: &Request,
    dir: &Path,
    parent: &str,
    depth: usize,
    secret: &str,
    bytes: u64,
) -> Result<()> {
    let mut child = spawn(dir, r, secret).await?;
    let pipe = BufReader::with_capacity(131072, child.stdout.take().unwrap());
    let result = consume(
        j,
        pipe,
        parent,
        depth,
        bytes.saturating_mul(300).max(64 << 20),
        secret,
    )
    .await;
    if result.is_err()
        && child.try_wait()?.is_none()
        && tokio::time::timeout(std::time::Duration::from_millis(80), child.wait())
            .await
            .is_err()
    {
        let _ = child.kill().await;
    }
    let code = child.wait().await?.code();
    match code {
        Some(21) => bail!("隔离能力不可用"),
        Some(22) => bail!("需要密码"),
        Some(23) => bail!("密码错误或密文损坏"),
        Some(24) => bail!("缺卷或起始卷错误"),
        Some(25) => bail!("归档损坏、截断、混卷或算法不支持"),
        Some(27) => bail!("拒绝链接或特殊文件"),
        Some(28) => bail!("重复文件名"),
        _ => result?,
    }
    ensure!(code == Some(0), "解码器异常退出");
    Ok(())
}

pub async fn inspect(j: &mut Job, secret: &str) -> Result<()> {
    let ids: Vec<String> = serde_json::from_value(j.req["ids"].clone())?;
    ensure!(!ids.is_empty() && ids.len() <= 100, "卷数无效");
    let limits = j.state.cfg.limits.clone();
    let mut inputs = Vec::new();
    let mut names = vec![];
    let mut vols = vec![];
    let mut bytes = 0;
    for id in &ids {
        let o = Object::find(&j.state, &j.task, id).await?;
        ensure!(o.parent.is_none(), "请选择原件");
        let v = volume(&o.name)?;
        bytes += o.size;
        names.push(format!("part{}", v.suffix));
        vols.push(v);
        j.roots.push(o.id.clone());
        inputs.push(o);
    }
    j.report = json!({"analysis_id":j.id,"volumes":j.roots,"listed":false,"readable":false,"integrity":false,"complete":false,"executed":false});
    let first = &inputs[0];
    if first.meta["sensitive"] == true {
        bail!("凭据文件不允许归档");
    }
    let style = vols[0].style;
    ensure!(ids.len() == 1 || style != "single", "不支持的分卷命名");
    for (i, v) in vols.iter().enumerate() {
        ensure!(v.key == vols[0].key && style == v.style, "混入其他归档");
        ensure!(
            if style == "spanned" && i + 1 == ids.len() {
                v.index == u32::MAX
            } else {
                v.index as usize == i + 1
            },
            "缺卷、重复或顺序错误"
        );
    }
    let tmp = tempfile::tempdir_in(&j.dir)?;
    for (o, name) in inputs.iter().zip(&names) {
        linked(
            &j.state,
            o,
            &o.verify(&j.state).await?,
            &tmp.path().join(name),
        )?;
    }
    let fmt = first.meta["archive"].as_str();
    j.report["format"] = json!(fmt.unwrap_or(&first.kind));
    let mut queue = VecDeque::new();
    let mut warnings = vec![];
    if first.meta["pe"]["installer_hint"].is_string() && fmt.is_none() {
        warnings.push("安装器内部内容未确认".into());
    }
    if let Some(fmt) = fmt {
        let r = Request {
            paths: names,
            format: fmt.into(),
            spanned: style == "spanned" && ids.len() > 1,
            offset: first.meta["offset"].as_u64().unwrap_or(0),
            seconds: limits.seconds,
            memory: limits.memory,
            expanded: limits.expanded,
            patcher: None,
        };
        run(j, &r, tmp.path(), &first.id, 1, secret, bytes).await?;
        j.report["integrity"] = json!(true);
        if !j.objects.iter().any(|o| o.path.is_some()) {
            warnings.push("压缩包没有普通文件".to_string());
        }
        queue.extend(0..j.objects.len());
    } else {
        ensure!(
            inputs.len() == 1 && !matches!(style, "part" | "split"),
            "归档头不可识别"
        );
        j.report["readable"] = json!(true);
        j.report["integrity"] = json!(true);
        if matches!(
            first.kind.as_str(),
            "unknown" | "unknown_archive" | "executable" | "ole_installer"
        ) || first.kind == "exe" && first.meta["pe"].is_null()
        {
            warnings.push("格式未知或安装内容无法确认".into());
        }
    }
    while let Some(i) = queue.pop_front() {
        let o = &j.objects[i];
        if matches!(
            o.kind.as_str(),
            "unknown_archive" | "ole_installer" | "executable"
        ) || o.kind == "exe" && o.meta["pe"].is_null()
        {
            warnings.push(format!("无法充分解析 {}", o.id));
        }
        if o.meta["sensitive"] == true
            || o.meta["pe"]["installer_hint"].is_string() && !o.meta["archive"].is_string()
        {
            warnings.push(format!("含凭据或无法展开安装内容 {}", o.id));
        }
        let Some(fmt) = o.meta["archive"].as_str() else {
            continue;
        };
        if o.depth >= limits.depth {
            warnings.push(format!("达到嵌套上限 {}", o.id));
            continue;
        }
        let nested = tempfile::tempdir_in(&j.dir)?;
        std::fs::hard_link(j.dir.join(&o.id), nested.path().join("part"))?;
        let r = Request {
            paths: vec!["part".into()],
            format: fmt.into(),
            spanned: false,
            offset: o.meta["offset"].as_u64().unwrap_or(0),
            seconds: limits.seconds,
            memory: limits.memory,
            expanded: limits.expanded,
            patcher: None,
        };
        let (id, depth, size) = (o.id.clone(), o.depth + 1, o.size);
        let before = j.objects.len();
        match run(j, &r, nested.path(), &id, depth, secret, size).await {
            Ok(()) => {
                queue.extend(before..j.objects.len());
                j.objects[i].meta["integrity"] = json!(true);
            }
            Err(e) => {
                // No unverified children may outlive a failed nested stream.
                for item in j.objects.drain(before..) {
                    if item.path.is_some() {
                        std::fs::remove_file(j.dir.join(item.id))?;
                    }
                }
                let kept = j
                    .objects
                    .iter()
                    .map(|o| o.id.as_str())
                    .collect::<std::collections::HashSet<_>>();
                for entry in j.dir.read_dir()? {
                    let file = entry?;
                    if file.file_type()?.is_file()
                        && !kept.contains(file.file_name().to_string_lossy().as_ref())
                    {
                        std::fs::remove_file(file.path())?;
                    }
                }
                warnings.push(format!("{id}: {e}"));
                j.objects[i].meta["integrity"] = json!(false);
                j.objects[i].meta["error"] = json!(e.to_string());
            }
        }
    }
    drop(tmp);
    for o in &inputs {
        o.verify(&j.state).await?;
    }
    let mut kinds = BTreeMap::<_, usize>::new();
    let mut files = vec![];
    let mut docs = vec![];
    for o in &j.objects {
        *kinds.entry(&o.kind).or_default() += 1;
        if o.path.is_some() {
            files.push((&o.name, o.size, &o.hash));
        }
        if o.kind == "text" {
            docs.push(&o.id);
        }
    }
    files.sort();
    let mut h = Sha256::new();
    for f in &files {
        h.update(serde_json::to_vec(f)?);
    }
    j.report["file_count"] = json!(files.len());
    j.report["entry_count"] = json!(j.objects.len());
    j.report["bytes"] = json!(j.progress);
    j.report["types"] = json!(kinds);
    j.report["active_files"] = json!(j
        .objects
        .iter()
        .chain(&inputs)
        .filter(|o| o.meta["active"] == true)
        .count());
    j.report["risk_summary"] = json!({"requires_scan":true,"nested_archives":j.objects.iter().filter(|o|o.meta["archive"].is_string()).count(),"unresolved":warnings.len(),"untrusted_text":docs.len(),"policy":"all_files"});
    j.report["documents"] = json!(docs.into_iter().take(20).collect::<Vec<_>>());
    j.report["fingerprint"] = json!(format!("{:x}", h.finalize()));
    j.report["complete"] = json!(warnings.is_empty());
    j.report["warnings"] = json!(warnings.into_iter().take(30).collect::<Vec<_>>());
    Ok(())
}

pub async fn patch(j: &mut Job) -> Result<()> {
    let action = j.req["action"].as_str().unwrap_or_default().to_owned();
    ensure!(matches!(action.as_str(), "create" | "apply"), "无效的操作");
    let bin = j
        .state
        .cfg
        .agent_binary_patcher
        .as_ref()
        .context("未配置 Binary-Patcher-Rs")?
        .canonicalize()?;
    ensure!(
        !bin.starts_with(j.state.sandbox.root())
            && !j
                .state
                .sandbox
                .nas_roots()
                .iter()
                .any(|p| bin.starts_with(p)),
        "禁止运行样本目录内的程序"
    );
    let tmp = tempfile::tempdir_in(&j.dir)?;
    let mut ids = vec![];
    for (key, file) in [("target_path", "old"), ("patch_path", "input")] {
        let o = Object::find(&j.state, &j.task, j.req[key].as_str().unwrap_or_default()).await?;
        ensure!(
            matches!(o.source.as_str(), "local" | "binary_patcher")
                && o.meta["patch_authorized"] == true,
            "仅限人工授权的本地测试文件"
        );
        linked(
            &j.state,
            &o,
            &o.verify(&j.state).await?,
            &tmp.path().join(file),
        )?;
        ids.push(o.id);
    }
    let lim = j.state.cfg.limits.clone();
    let cap = lim.file.min(256 << 20);
    j.charge(cap).await?;
    j.progress = 0;
    let output = tmp.path().join("output");
    std::fs::File::create_new(&output)?;
    let req = Request {
        paths: vec![],
        format: action.clone(),
        spanned: false,
        offset: 0,
        memory: lim.memory,
        seconds: lim.seconds.min(180),
        expanded: cap,
        patcher: Some(bin.to_str().context("程序路径无效")?.into()),
    };
    let mut child = spawn(tmp.path(), &req, "").await?;
    ensure!(
        tokio::time::timeout(std::time::Duration::from_secs(req.seconds), child.wait())
            .await
            .context("补丁工具超时")??
            .success(),
        "补丁工具返回失败"
    );
    let mut o = Object::file(
        if action == "create" {
            "delta.patch"
        } else {
            "restored.bin"
        },
        "binary_patcher",
        Some(ids[1].clone()),
        1,
    );
    let mut file = std::fs::File::open(&output)?;
    o.size = file.metadata()?.len();
    ensure!(o.size > 0 && o.size <= cap);
    let mut h = Sha256::new();
    std::io::copy(&mut file, &mut h)?;
    let hash = format!("{:x}", h.finalize());
    if action == "apply" {
        ensure!(j.req["expected_sha256"] == hash, "还原结果校验失败");
    }
    o.hash = Some(hash);
    o.kind = if action == "create" {
        "hdiff"
    } else {
        "binary"
    }
    .into();
    o.meta = json!({"inputs":ids,"patch_authorized":true});
    let dest = j.dir.join(&o.id);
    std::fs::set_permissions(&output, std::fs::Permissions::from_mode(0o400))?;
    std::fs::rename(output, &dest)?;
    o.path = Some(
        dest.strip_prefix(j.state.sandbox.root())?
            .to_string_lossy()
            .into(),
    );
    j.progress = o.size;
    j.report = o.summary();
    j.objects.push(o);
    Ok(())
}
