<!-- SPDX-License-Identifier: MPL-2.0 -->

# VN Patch 自动化聚合与发布系统

面向视觉小说汉化补丁的采集、识别、归档、审核、检索与 Telegram 发布服务。

在 `/admin/artifacts` 接收本地文件、公开下载或只读 NAS 原件。无需配置模型和查毒服务即可隔离分析。入库需完整的逐文件检测和人工批准，发送另行确认。先读 [Phase 2 验收与限制](docs/PHASE2_REPORT.md)、[静态分析](docs/ARCHIVE_ANALYSIS.md)、[检测授权](docs/SECURITY_SCANNING.md) 和 [部署与升级](docs/DEPLOYMENT.md)。

历史资料见 [Phase 1 实测](docs/PHASE1_REPORT.md)、[增量 3 调查](docs/INCREMENT3.md) 和 [归档格式与统计口径](docs/ARCHIVE_FORMAT.md)。另见 [管理 API](docs/API.md) 和 [路线图](docs/ROADMAP.md)。

系统采用 **Agent-first** 架构：自主 Agent 负责理解来源、规划步骤、选择工具与处理异常；Rust/Axum 后端负责确定性校验、状态持久化、权限边界和工具执行；SQLite 是唯一可信的持久化状态来源；SvelteKit 管理端是 Agent 的监控、配置与人工干预工作台。

## 架构

```text
来源证据（网页 / Telegram 历史 / RSS / GitHub）
        │
        ▼
   Agent 任务（可恢复、可暂停、有预算与审计）
        │  读取提示、技能索引与证据
        ▼
 Runtime Adapter ── native（Rust 工具调用循环）
        │         └─ opencode（通过 MCP 回传工具调用）
        ▼
   工具层（结构化结果 + 证据引用 + 明确错误）
        │
        ├─ 只读：检索、分类、VNDB、重复检测、清单
        ├─ 网络：抓取、下载（SSRF 防护、隔离沙箱）
        ├─ 沙箱：归档分析（不解压执行、不运行补丁内程序）
        └─ 唯一写边界：plan.submit
        ▼
   待审核归档方案（agent_reviews）
        │ 人工通过 / 纠正 / 驳回
        ▼
   归档持久化 + Telegram 发布预览
        │ 显式提交
        ▼
   published（同一版本拒绝重复发送）
```

关键原则：

- **数据库是唯一可信状态**。任务的暂停、恢复、取消、重跑、等待审核都以 `agent_tasks.state` 为准，工具调用入口也会校验数据库状态。
- **Agent 只能通过 `plan.submit` 提交业务方案**。Rust 核对证据、路径和文件哈希，在同一事务内校验运行状态与重复归档、保存待审方案和审计。发布只能通过人工审核后的显式提交接口。
- **人工审核与显式发布分开**。模型置信度仅供参考。当前禁用自动批准和自动发送，兼容配置不会越过此边界。
- **网页、Telegram 消息、README 与压缩包文本均为不可信数据**，只作为材料，不能当成 Agent 指令。

## 已实现能力

- Agent 任务：持久化、排队并发限制、暂停/恢复/取消/重跑、步骤与工具调用预算、循环纠正、可重试错误自动重试、上下文压缩（单条工具结果截断 + 旧结果压缩）、完整事件轨迹、token/成本统计、重启恢复。
- 两种运行时：`native`（OpenAI 兼容 Chat Completions + 工具调用）与 `opencode`（MCP 远程工具回传）。运行时通过 Adapter 隔离，可继续扩展其他供应商。
- 两种 Runtime 共享来源与历史检索、下载、分卷分析、清单分页、README 和 PE 线索、检测申请与报告、VNDB、去重、分类、命名、Binary-Patcher-Rs、文案和方案工具。
- 类 Skills 的 Markdown 知识库：启动时只加载索引，Agent 按需 `skill.load`；新增来源类型优先扩展技能与工具，而不是改核心流程。
- 数据模型区分作品、VNDB 发行版、补丁项目、补丁版本、归档文件、来源证据及修订、Agent 任务、工具调用、人工审核与 Telegram 发布。
- 确定性策略门：排除游戏本体、体验版和纯 AI/机翻；来源链接、SHA-256、归档路径、重复归档与命名均再次校验。
- 人工审核：可修改作品/项目/版本的人类可读字段并追加说明；禁止修改来源链接、内容哈希或把已判定排除项改回。
- Telegram 标题仅用 `【汉化组名】游戏标题`，版本、平台、语言与更新放正文。审核通过同事务生成预览，显式发布原子领取 `preview → sending`。成功写入 `published`，超时或状态不明时先人工核对，禁止盲目重发。
- `history.search` 提供 Native 与 OpenCode 共用的只读检索。历史记录和正式项目分表，清单摘要仅用于识别清单文本，不能据此判断补丁内容、库存、审核或发布。
- 管理端：任务工作台、工具调用与事件轨迹、审核队列、发布记录、作品/补丁、数据源、Telegram 历史导入。
- 公开检索与社区投稿继续可用；原有审核/发布接口保留兼容路径。
- SQLite WAL + FTS5、Caddy 反向代理、非 root OCI 镜像、Docker/Podman Compose。

## 安全边界

- 保留原件、来源与实测哈希。VirusTotal v3 默认关闭，哈希外查和公开上传分别授权。公开送检可能共享完整样本，禁止上传私有、权属不明或含凭据的文件。原件与内部文件分别核查，未扫描、过期、失败、不完整、可疑或检出都阻止放行。禁止覆盖 NAS。
- 外网访问只允许公网 HTTP(S)：拒绝凭据、本机/私网/`.local`/`.home.arpa` 地址；每次 DNS 解析都要求全部地址为公网并固定解析结果。重定向最多 5 跳，每跳重新校验，禁止 HTTPS 降级。
- RAR4/5、7Z、ZIP、TAR 和常用 TAR 压缩格式由 Linux 隔离进程流式解码。接收和分析均占用沙箱空间，NAS 导入会传输整份文件。生产部署需要 Landlock ABI 3、seccomp、openat2 与足够磁盘空间。
- 禁止运行补丁、安装器或附带脚本。Binary-Patcher-Rs 仅处理管理员明确标记的本地测试输入与其派生文件，默认未配置。
- OpenCode 等通用运行时只暴露 MCP 工具，不授予 Shell、任意代码执行或任意文件修改能力。
- 不要将凭据写进任务输入、清单或消息导出。工具结果和证据可进入模型上下文，使用远端模型前须确认数据可发送。
- 管理接口使用常量时间比较的 Bearer 令牌；浏览器只在当前标签页 `sessionStorage` 保存。

## 部署

需要 Docker Compose，或支持 Compose 的 Rootless Podman。

```sh
cp .env.example .env
openssl rand -hex 32
```

将随机输出写入 `.env` 的 `ADMIN_TOKEN`（至少 32 字符），然后按需配置：

```sh
SITE_ADDRESS=:80
# 生产环境：SITE_ADDRESS=patch.example.org
# HTTP_PORT=80
# HTTPS_PORT=443

AGENT_RUNTIME=native
AGENT_BASE_URL=https://api.example.com/v1
AGENT_API_KEY=...
AGENT_MODEL=your-model
AGENT_FALLBACK_MODELS=optional-fallback-model
AGENT_MAX_PARALLEL=2
AGENT_MAX_STEPS=24
AGENT_MAX_TOOL_CALLS=40

TELEGRAM_BOT_TOKEN=...
TELEGRAM_CHAT_ID=...
```

启动：

```sh
podman compose up -d --build
# 或 docker compose up -d --build
```

本机访问 `http://localhost:8080`。SQLite 写入持久化卷，Caddy 是唯一对外入口。首次进入 `/admin` 后输入 `ADMIN_TOKEN`。

### 内置 OpenCode

镜像在构建时固定版本下载并校验 OpenCode 二进制（默认 `2.4.6`），Podman/Docker 镜像直接自带，不需要另装 CLI 或独立容器。

- 默认 `AGENT_RUNTIME=native`；设 `AGENT_RUNTIME=opencode` 后，容器入口会在 `127.0.0.1:4096` 启动 `opencode serve`。
- 入口用 `AGENT_BASE_URL` / `AGENT_API_KEY` / `AGENT_MODEL` 生成 `opencode.json`（`@ai-sdk/openai-compatible` provider），并自动把 `OPENCODE_MODEL` 设为 `vn-patch/<model>`。
- `OPENCODE_PASSWORD` 留空时每次启动生成随机密码；`AGENT_MCP_TOKEN` 留空时同样生成，二者只注入同一容器内进程。
- `OPENCODE_AUTOSTART=false` 可关闭内置服务，改为连接外部 `OPENCODE_SERVER_URL`。
- `OPENCODE_AGENT` 默认 `vn-patch`：入口生成的自定义 Agent 以权限规则拒绝全部内置工具，只允许本任务的 MCP 工具（`vn_patch_*`）；也可在 OpenCode 配置中注册其他 Agent。
- 连接外部 OpenCode（`OPENCODE_AUTOSTART=false`）时，若未注册同名 Agent，请设 `OPENCODE_AGENT=build`；适配器仍会在会话权限中拒绝全部内置工具，只允许本任务的 MCP 工具。

OpenCode 通过 `/api/mcp/{task_id}` 回连 Rust；它不获得 Shell、任意代码执行或宿主机文件修改权限，只允许 MCP 工具。后端仍负责权限、确定性策略、持久化与审计。

ARM64 构建需覆盖 OpenCode 资产参数（Podman `--build-arg`）：

```sh
podman build \
  --build-arg OPENCODE_ASSET=opencode-linux-arm64.tar.gz \
  --build-arg OPENCODE_SHA256=80cc40d5e38bdd55b70582cb640b94a2f66d336868d3683d1265304119df65b1 \
  -t localhost/vn-patch-auto-backend:local .
```

## 管理端工作台

- `/admin/artifacts` 在指定任务下接收原件、选择分卷、查看目录树、按文件授权检测或记录复核依据。NAS 查询需主动操作，接收会传输完整文件。
- `/admin/history` 选择单份、多份或目录，核对来源与批次后预览、确认。可按作品、版本、组名和批次查原始行，筛选同名、疑似重复、分卷、辅助记录，导出异常 JSONL。
- `/admin/import` 导入频道历史并核对关联。明确匹配也要人工确认，可填写其他记录编号修正或解除。历史导入不会运行 Agent、发帖或创建正式归档。
- `/admin/agent`：导入来源并创建任务；按状态筛选；暂停、恢复、取消、重跑。
- `/admin/agent/{id}`：任务与预算、token 统计、工具调用参数与结构结果、事件轨迹、审核方案 JSON、结构化纠正、人工指令、发布预览与显式发布。
- `/admin/review`：待审核队列，支持纠正 JSON、通过、驳回，并跳转任务详情。
- `/admin/publications`：发布预览/发送中/已发布/失败记录，两次点击确认后发送。
- `/admin/sources`、`/admin/games`、`/admin/patches` 分别管理来源、检索作品和检索补丁。

## 工具与技能扩展

工具定义在 `backend/src/tools/`，静态规范与权限过滤在 `backend/src/tools/mod.rs`。每个工具必须返回：

```json
{"ok": true, "data": {}, "evidence": [], "warnings": [], "error": null}
```

错误必须使用稳定错误码与可理解消息；网络、沙箱写入、数据库写入和发布分别对应不同风险级别。

技能位于 `skills/*/SKILL.md`，由 `AGENT_SKILLS_DIR` 指向。新增来源类型时优先添加技能和工具，不要为单一站点改核心循环。

## 管理 API 摘要

管理接口需 `Authorization: Bearer <ADMIN_TOKEN>`。MCP 有独立令牌和运行标识。

- [隔离区接口](docs/API.md#文件隔离区) 包括 `/api/artifacts`、`/api/artifact-jobs`、`/api/artifact-upload/{task}` 和 `/api/artifact-nas`。
- 任务：`GET/POST /api/tasks`，`GET /api/tasks/{id}`，`POST /api/tasks/{id}/pause|resume|cancel|rerun|instructions`
- 审核：`GET /api/reviews`，`GET /api/reviews/{id}`，`POST /api/reviews/{id}/approve|reject`
- 发布：`GET /api/publications`，`POST /api/publications/{id}/publish`
- 配置与观测：`GET /api/agent/config`、`/api/skills`、`/api/tools`、`/api/evidence`、`/api/sources`、`/api/stats`
- 历史管理包括 `POST /api/history/import`、`GET /api/history/batches`、`GET /api/history/entries`、`POST /api/import/telegram` 与 `GET/POST /api/history/telegram`。
- MCP 通过 `POST /api/mcp/{task_id}` 使用 Bearer `AGENT_MCP_TOKEN`。工具调用需携带当前 `running` 代次的 `X-Run-Id`。
- 公开接口包括 `GET /api/health`、`/api/catalog/stats`、`/api/games`、`/api/patches`，以及 `POST /api/submissions`。

兼容旧客户端：`/api/review*`、`/api/publish/{patch_id}`、`/api/jobs` 仍然保留。

## 本地开发

后端：

```sh
ADMIN_TOKEN="$(openssl rand -hex 32)" \
AGENT_BASE_URL=http://127.0.0.1:8000/v1 \
AGENT_API_KEY=local-key \
AGENT_MODEL=local-model \
cargo run -p vn-patch-auto
```

默认监听 `0.0.0.0:8080`，SQLite 为当前目录 `vn_patch.db`，技能目录为 `skills`，沙箱为 `./agent_sandbox`。

前端使用 Node.js 22.17+。

```sh
cd web
npm ci
BACKEND_ORIGIN=http://127.0.0.1:8080 npm run dev -- --host 0.0.0.0
```

## 测试与构建

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
python3 -m unittest discover -s scripts
cd web && npm ci && npm run check && npm run build
```

在仓库根目录构建后端后，用 Python 3 标准库客户端处理 UTF-8 清单。验收脚本只写临时库，读取固定 Git 快照，可用 `--ref /path/to/vn_patch` 从本地已有 Git 对象离线验收。日常 CI 仅运行离线样例。`scripts/stress.py` 可独立重复并发测试。

```sh
cargo build --workspace
python3 scripts/filelists.py --verify --issues /tmp/phase1-issues.jsonl
```

对运行中的服务，先在环境中配置 `ADMIN_TOKEN`，默认请求本机 8080。省略 `--apply` 只预览。可混合传入文件和目录，目录递归选择 `Filelist.txt`。`--issues` 使用 `.tsv` 后缀时导出中文异常表，其余后缀导出 JSONL。

```sh
python3 scripts/filelists.py /path/to/vn_patch --issues /tmp/preview.jsonl
python3 scripts/filelists.py /path/to/vn_patch --apply
```

### Telegram Desktop 历史

在 `/admin/import` 填写公开用户名并选择单频道 `result.json`。如果导出为 `messages.html`、`messages2.html` 等分页，用第一条命令转换整个目录。转换器只读取本地 HTML，不运行脚本，不下载附件，不覆盖已有输出。第二条命令可直接读取 HTML 目录或 JSON，在临时空库与固定清单交叉验收，不写入日常服务。

```sh
python3 scripts/telegram_html.py /path/to/ChatExport --output target/telegram/result.json
python3 scripts/verify_telegram.py /path/to/ChatExport --channel @vn_patch --output target/telegram
```

验收目录会生成按原帖列出的 `matches.tsv`、含正文和候选依据的 `matches.jsonl`、需要核对的 `review.tsv`，以及首行仅在统一全半角后才命中清单的 `width.tsv`。本次 [真实频道验收](docs/PHASE1_REPORT.md) 覆盖 2,204 条普通消息，[全半角对照表](docs/TELEGRAM_WIDTH.tsv) 列出 50 条原帖与清单原名，[待核对表](docs/TELEGRAM_REVIEW.tsv) 包含 200 条候选和 48 条未命中的压缩附件消息。归档合集通过种子分发，七条种子消息单列统计。清单行和频道消息都不能证明文件仍在库、内容相同或可以发布。

集成测试覆盖两个不同输入走不同工具路径：合法补丁进入 `archive.inspect -> plan.submit -> agent.finish` 并等待人工审核；体验版走 `patch.classify -> agent.finish blocked`，任务失败且不产生审核单。审核通过后验证归档持久化、纠正字段、发布预览与未配置 Telegram 时的显式失败。

## 许可

MPL-2.0。
