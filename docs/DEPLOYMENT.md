# 部署与升级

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

## 隔离区上线检查

使用 64 位 Linux，内核需支持 `openat2`、`close_range`、Landlock ABI 3 和 seccomp BPF。镜像以 UID 10001 运行，Compose 丢弃 capabilities、启用 no-new-privileges，限制进程数 256。保留容器运行时的外层防护。若归档作业报隔离能力不可用，检查内核配置、LSM 和容器运行时允许的系统调用，禁止以 privileged 或关闭隔离来修复。健康检查只证明 HTTP 服务在线，部署后应使用无害小 ZIP 验证归档进程。

`/data/sandbox` 用独立、不可公开访问且支持硬链接和 Unix 权限的本地文件系统。不要把它放在 NAS、静态站点或可被其他服务写入的目录。只读导入需另配只读挂载，并把容器内路径写入 `AGENT_NAS_ROOTS`，多个根用冒号分隔。默认无挂载。**接收会完整复制文件**，跨站点挂载请先评估流量。不要以真实远程目录做压力测试。

按 [资源表](ARCHIVE_ANALYSIS.md) 设置 `.env`。为原件、内部文件、失败后的重试、数据库、WAL 和备份预留空间。容器内存预算要覆盖两个并发作业、主服务及可选 OpenCode。代理需允许上传路由的大请求体并保留 `Content-Length`，调整读写超时，关闭请求体记录。浏览器通过同源 `/api` 直达后端。历史导入仍有独立上限。

`VT_API_KEY` 可留空。配置前核对 [授权和服务条款](SECURITY_SCANNING.md)，密钥只注入后端，禁止加入前端构建变量、任务或 Git。内置 OpenCode 启动前移除 VT、Bot、管理员与 GitHub 令牌。可选差分工具通过 `AGENT_BINARY_PATCHER_BIN` 指向受信、只读、在样本目录外的 Linux 可执行文件，镜像默认不附带。镜像包含 UnRAR 解码代码，分发时保留 [许可声明](ARCHIVE_ANALYSIS.md#unrar-许可)。

## 升级前后

- 先停止写入和任务执行，记录旧镜像版本、部署配置、挂载点和当前发布状态。Compose 默认数据库为 `vn_patch_data` 卷内的 `/data/vn_patch.db`，沙箱在 `/data/sandbox`。备份整个数据卷与配置，限制访问权限。使用 SQLite 联机备份 API 或停机后完整备份 WAL 相关文件，不能只拷贝活跃的主文件。
- 在隔离副本上先验证备份可读并做升级演练。不要给副本真实频道凭据、NAS 写权限或真实来源任务执行权限。普通启动会恢复运行任务并轮询启用的来源。仅验证迁移时可使用 `cargo test --workspace upgrade_existing_v3_database`，测试自动创建临时文件库。
- 启动新后端会执行 SQLx 增量迁移 `0004` 至 `0007`。原迁移保持原校验和。`0004` 补充运行代次、任务幂等键、修订 URL 和版本可见性。`0005` 创建历史清单、记录和作品关联。`0006` 增加频道历史及人工决定。`0007` 增加隔离作业、文件、查毒队列、请求配额、报告和正式归档关联。
- 已可见的历史版本和旧待审记录保留。旧版缺实测文件证据的审核单不能批准或直接发布，应重新调查并提交新单。旧版曾在提交时更新作品或项目，升级无法还原已被覆盖且没有留存快照的旧值。必要时在隔离副本比对备份和导出再人工核对。
- 检查 `PRAGMA integrity_check`、`PRAGMA foreign_key_check`、迁移表、公开检索、待审队列和已发布记录。未决方案恢复等待审核，无方案的运行任务重新排队，暂停任务保留。`sending` 等状态不明的记录先人工核实，不能直接重发。
- 回滚时停止新服务，另存新写入数据和审计记录，再恢复旧镜像、配置和成套备份。不要仅把旧进程指向已升级的库，不要通过删除迁移记录回滚。

## 操作限制

导出、沙箱和 SQLite 可能包含未公开文本或文件，限制访问、加密备份并按权限管理。已完成的隔离文件会参与再次验哈希，不能只恢复数据库或直接删除文件。未扫描时仅允许隔离调查。永不运行补丁和安装程序。当前不向 NAS 写入，人工审核与显式发送保持分离。后续接入条件见 [路线图](ROADMAP.md)。
