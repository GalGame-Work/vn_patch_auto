# Phase 1 部署与升级

应用按单个 Rust 服务进程管理一个 SQLite 数据库设计。启动时会接管遗留的运行任务，不要让多个副本同时对同一数据库执行恢复。生产部署建议用 [仓库 Compose 配置](../compose.yaml)，令牌和导出文件不得入库到 Git。

## 构建与启动

1. 从 `.env.example` 创建本地 `.env`，设置独立且至少 32 字符的 `ADMIN_TOKEN`。先保持 `PUBLISH_MODE=manual`、`AGENT_AUTO_PUBLISH=false`，不填 Bot 凭据且不挂载 NAS 即可导入和核对历史。历史接口无需模型密钥。
2. Native 需配置 `AGENT_BASE_URL`、`AGENT_API_KEY`、`AGENT_MODEL`。容器设 `AGENT_RUNTIME=opencode` 后启动内置服务。入口脚本可生成独立的 `AGENT_MCP_TOKEN` 和 `OPENCODE_PASSWORD`，并把模型配置写入 `/data/opencode/opencode.json`，备份时按凭据保护。外部服务要明确配置这两项、`OPENCODE_SERVER_URL` 和可回连 Rust 的 `AGENT_MCP_BASE_URL`。若默认使用 Native 但个别任务切换到 OpenCode，需另行提供可用的 OpenCode 服务。升级适配器与 Rust 时应同步更新，以支持 `X-Run-Id`。
3. 本地可分别构建镜像，部署时由 Compose 构建并通过 Caddy 提供同源 `/api`。远程生产入口要启用 HTTPS，禁止直接公开内部 OpenCode 服务。前端使用 Node.js 22.17+，`npm ci` 会读取 Vite 配置和 `src/app.html`。

```sh
podman build -t localhost/vn-patch-auto-backend:local .
podman build -t localhost/vn-patch-auto-web:local ./web
podman compose up -d --build
curl --fail http://127.0.0.1:8080/api/health
```

4. 访问 `/admin/history`，保存管理员令牌，刷新并预览清单。核对来源后确认导入。频道历史在 `/admin/import` 单独导入。反向代理需允许对应请求体，Rust 上限 50 MiB。目录导入由客户端读取 `Filelist.txt`，无需挂载历史仓库到服务。
5. 频道导入每次最多 5000 条，工作台文件上限 45 MiB。若 Telegram Desktop 导出为 HTML，在本机按 [转换步骤](../README.md#telegram-desktop-历史) 读取完整分页，再上传生成的 JSON。保留导出原件，不在生产数据库做修订演练。`scripts/verify_telegram.py` 在临时目录启动独立后端，退出时清理该库，只留下指定目录内的查验结果。

## 升级前后

- 先停止写入和任务执行，记录旧镜像版本、部署配置、挂载点和当前发布状态。Compose 默认数据库为 `vn_patch_data` 卷内的 `/data/vn_patch.db`，沙箱在 `/data/sandbox`。备份整个数据卷与配置，限制访问权限。使用 SQLite 联机备份 API 或停机后完整备份 WAL 相关文件，不能只拷贝活跃的主文件。
- 在隔离副本上先验证备份可读并做升级演练。不要给副本真实频道凭据、NAS 写权限或真实来源任务执行权限。普通启动会恢复运行任务并轮询启用的来源。仅验证迁移时可使用 `cargo test --workspace upgrade_existing_v3_database`，测试自动创建临时文件库。
- 启动新后端会执行 SQLx 增量迁移 `0004` 至 `0006`。原迁移保持原校验和。`0004` 补充运行代次、任务幂等键、修订 URL 和版本可见性。`0005` 创建历史清单、记录和作品关联。`0006` 增加频道历史及人工决定，把带旧导入标记的记录保留用于追踪并从公开版本中隔离。
- 旧版曾在提交时更新作品或项目，升级无法还原已被覆盖且没有留存快照的旧值。旧导入器可能用当前时间替代未知日期，迁移不把它认作原始时间。必要时在隔离副本比对旧备份和导出再人工核对。旧待审核单保留兼容审批路径，新方案才执行提交后再物化的流程。
- 检查 `PRAGMA integrity_check`、`PRAGMA foreign_key_check`、迁移表、公开检索、待审队列和已发布记录。未决方案恢复等待审核，无方案的运行任务重新排队，暂停任务保留。`sending` 等状态不明的记录先人工核实，不能直接重发。
- 回滚时停止新服务，另存新写入数据和审计记录，再恢复旧镜像、配置和成套备份。不要仅把旧进程指向已升级的库，不要通过删除迁移记录回滚。

## 操作限制

导出、沙箱和 SQLite 可能包含未公开文本或文件，限制访问、加密备份并按权限管理。下载后需在隔离环境核对实测哈希和查毒结果。当前没有 VirusTotal 自动查验，不能把“未扫描”解读为安全。永不运行补丁和安装程序。当前不向 NAS 写入，人工审核与显式发送保持分离。后续接入条件见 [路线图](ROADMAP.md)。
