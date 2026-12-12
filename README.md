<!-- SPDX-License-Identifier: MPL-2.0 -->

# VN Patch 自动化聚合与发布系统

面向视觉小说汉化补丁的采集、识别、归档、审核、检索与 Telegram 发布服务。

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
- **Agent 不能绕过工具层写数据库或发布**。`plan.submit` 是唯一允许的写边界，并在事务中完成确定性策略校验；发布只能通过人工审核后的显式提交接口。
- **模型自报置信度不等于发布授权**。默认人工审核；自动发布必须同时满足可信来源、自动模式和确定性阈值。
- **网页、Telegram 消息、README 与压缩包文本均为不可信数据**，只作为材料，不能当成 Agent 指令。

## 已实现能力

- Agent 任务：持久化、排队并发限制、暂停/恢复/取消/重跑、步骤与工具调用预算、循环纠正、可重试错误自动重试、上下文压缩（单条工具结果截断 + 旧结果压缩）、完整事件轨迹、token/成本统计、重启恢复。
- 两种运行时：`native`（OpenAI 兼容 Chat Completions + 工具调用）与 `opencode`（MCP 远程工具回传）。运行时通过 Adapter 隔离，可继续扩展其他供应商。
- 工具系统：来源列表/抓取、网页抓取、Telegram 历史检索、NAS 扫描、下载与 SHA-256、ZIP/TAR 归档分析、README 读取、VNDB 查询、已有补丁检索、重复检测、补丁分类、命名、清单、Binary-Patcher-Rs、发布文案、归档方案提交、任务结束。
- 类 Skills 的 Markdown 知识库：启动时只加载索引，Agent 按需 `skill.load`；新增来源类型优先扩展技能与工具，而不是改核心流程。
- 数据模型区分作品、VNDB 发行版、补丁项目、补丁版本、归档文件、来源证据及修订、Agent 任务、工具调用、人工审核与 Telegram 发布。
- 确定性策略门：排除游戏本体、体验版和纯 AI/机翻；来源链接、SHA-256、归档路径、重复归档与命名均再次校验。
- 人工审核：可修改作品/项目/版本的人类可读字段并追加说明；禁止修改来源链接、内容哈希或把已判定排除项改回。
- Telegram：审核通过后生成预览文本；`preview -> sending` 原子领取，成功后置为 `published`，失败可重试，同一版本不会重复发送。
- 管理端：任务工作台、工具调用与事件轨迹、审核队列、发布记录、作品/补丁、数据源、Telegram 历史导入。
- 公开检索与社区投稿继续可用；原有审核/发布接口保留兼容路径。
- SQLite WAL + FTS5、Caddy 反向代理、非 root OCI 镜像、Docker/Podman Compose。

## 安全边界

- 外网访问只允许公网 HTTP(S)：拒绝凭据、本机/私网/`.local`/`.home.arpa` 地址；每次 DNS 解析都要求全部地址为公网并固定解析结果。重定向最多 5 跳，每跳重新校验，禁止 HTTPS 降级。
- 下载限制大小，不执行下载内容；归档分析不解压、不跟随符号链接，检查路径穿越与压缩炸弹，只读取有限大小的文本条目。
- 文件操作限制在 Agent 沙箱与只读 NAS 根目录内；Binary-Patcher-Rs 直接调用可执行文件，不经过 shell，并校验输入路径。
- OpenCode 等通用运行时只暴露 MCP 工具，不授予 Shell、任意代码执行或任意文件修改能力。
- 模型只看到脱敏配置与工具结果；原始凭据不会进入提示、任务输入或证据。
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

- `/admin/agent`：导入来源并创建任务；按状态筛选；暂停、恢复、取消、重跑。
- `/admin/agent/{id}`：任务与预算、token 统计、工具调用参数与结构结果、事件轨迹、审核方案 JSON、结构化纠正、人工指令、发布预览与显式发布。
- `/admin/review`：待审核队列，支持纠正 JSON、通过、驳回，并跳转任务详情。
- `/admin/publications`：发布预览/发送中/已发布/失败记录，两次点击确认后发送。
- `/admin/sources`、`/admin/games`、`/admin/patches`、`/admin/import`：数据源、作品、补丁与 Telegram 历史导入。

## 工具与技能扩展

工具定义在 `backend/src/tools/`，静态规范与权限过滤在 `backend/src/tools/mod.rs`。每个工具必须返回：

```json
{"ok": true, "data": {}, "evidence": [], "warnings": [], "error": null}
```

错误必须使用稳定错误码与可理解消息；网络、沙箱写入、数据库写入和发布分别对应不同风险级别。

技能位于 `skills/*/SKILL.md`，由 `AGENT_SKILLS_DIR` 指向。新增来源类型时优先添加技能和工具，不要为单一站点改核心循环。

## 管理 API 摘要

除公开接口外均需 `Authorization: Bearer <ADMIN_TOKEN>`。

- 任务：`GET/POST /api/tasks`，`GET /api/tasks/{id}`，`POST /api/tasks/{id}/pause|resume|cancel|rerun|instructions`
- 审核：`GET /api/reviews`，`GET /api/reviews/{id}`，`POST /api/reviews/{id}/approve|reject`
- 发布：`GET /api/publications`，`POST /api/publications/{id}/publish`
- 配置与观测：`GET /api/agent/config`、`/api/skills`、`/api/tools`、`/api/evidence`、`/api/sources`、`/api/stats`
- 历史导入：`POST /api/import/telegram`
- MCP：`POST /api/mcp/{task_id}`（Bearer `AGENT_MCP_TOKEN`，仅 running/waiting_review 任务可用）
- 公开：`GET /api/health`、`/api/games`、`/api/patches`，`POST /api/submissions`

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

前端：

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
cd web && npm ci && npm run check && npm run build
```

集成测试覆盖两个不同输入走不同工具路径：合法补丁进入 `archive.inspect -> plan.submit -> agent.finish` 并等待人工审核；体验版走 `patch.classify -> agent.finish blocked`，任务失败且不产生审核单。审核通过后验证归档持久化、纠正字段、发布预览与未配置 Telegram 时的显式失败。

## 许可

MPL-2.0。