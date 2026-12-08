<!-- SPDX-License-Identifier: MPL-2.0 -->

# VN Patch 自动化聚合与发布系统

面向视觉小说汉化补丁的采集、整理、审核、检索和 Telegram 发布服务。系统由 Rust/Axum 后端、SQLite（WAL + FTS5）、SvelteKit 管理前端和 Caddy 反向代理组成，可用 Docker Compose 或 Rootless Podman Compose 启动。

## 已实现能力

- GitHub Releases、RSS 2.0 和 Atom 增量采集；定时任务、失败隔离、网络请求指数退避重试、错误记录、链接与内容哈希去重。
- 社区公开链接投稿。投稿不触发服务器抓取下载；经来源链接和正文进入处理队列。
- 兼容 OpenAI Chat Completions 的结构化提取，使用严格 JSON Schema；未配置 AI 或调用失败时仍可人工审核。
- VNDB API 查询与游戏补全；以 VNDB ID、规范化标题和 VNDB 别名合并游戏实体。
- SQLite 游戏、补丁、版本、来源、审核、任务及发布记录；游戏名检索使用 FTS5，并保留 LIKE 回退。
- 管理端可新增数据源、审核条目、检索游戏与补丁、导入 Telegram Desktop 历史 JSON，并按发布模式手动发布或自动发布。
- Telegram Desktop 历史导入会建立本地索引并保存旧消息编号，不调用 Bot API，不会重新发布历史消息。
- Bearer 管理令牌；浏览器端只存于当前标签页的 `sessionStorage`。公开搜索和社区投稿不需要管理员令牌。
- OCI 多阶段镜像、非 root 后端运行用户、持久化 SQLite 卷、Caddy HTTPS 入口及 GitHub Actions 检查流程。

## 部署

需要 Docker Compose，或支持 Compose 的 Rootless Podman。默认映射本机 8080/8443 到容器 80/443，适合本地或内网试用。生产域名应先解析到服务器，并将 `HTTP_PORT=80`、`HTTPS_PORT=443` 映射到公网；Caddy 会自动申请和续期 TLS 证书。Rootless Podman 若不能绑定低位端口，需调整系统的非特权端口范围或在前面配置反向代理。SELinux enforcing 环境下，Compose 会用 `:Z` 为 Caddyfile 设置仅供代理容器访问的标签；不要通过关闭容器 SELinux 隔离来绕过拒绝。

```sh
cp .env.example .env
openssl rand -hex 32
```

把随机输出复制到 `.env` 的 `ADMIN_TOKEN`。至少 32 个字符。随后设置 `SITE_ADDRESS` 和 `PUBLISH_MODE`，并按需配置 AI、Telegram 环境变量：

```sh
# 本机或内网试用（默认 HTTP_PORT=8080、HTTPS_PORT=8443）
SITE_ADDRESS=:80

# 生产环境示例
# SITE_ADDRESS=patch.example.org
# HTTP_PORT=80
# HTTPS_PORT=443

podman compose up -d --build
```

Docker 用户可将 `podman compose` 替换为 `docker compose`。本机访问 `http://localhost:8080`；生产域名访问 `https://你的域名`。后端 SQLite 文件写入 `vn_patch_data` 卷，8080 端口只映射到 Caddy，不直接暴露后端。

首次进入 `/admin` 后，在侧栏填写 `ADMIN_TOKEN`。令牌关闭标签页后失效。若未设置令牌，后端仍提供公开搜索和投稿，但管理接口返回 503。

### 可选集成

- **AI**：设置 `AI_BASE_URL`（兼容 API 的根地址，例如 `https://api.openai.com/v1`）、`AI_API_KEY`、`AI_MODEL`。后端会请求 `{AI_BASE_URL}/chat/completions`。
- **Telegram**：创建 Bot、将其加入目标频道并授予发帖权限，然后设置 `TELEGRAM_BOT_TOKEN` 和 `TELEGRAM_CHAT_ID`。管理员可在补丁页发布；再次触发会编辑已有频道消息。
- **发布模式**：`PUBLISH_MODE=manual`（默认）表示人工审核后再手动发布；`review` 表示人工审核通过后自动发布；`automatic` 仅对启用的 GitHub/RSS/Atom 来源使用 AI 置信度不低于 0.90 的条目自动审核并发布，低置信度内容仍进入人工队列。自动模式不应用于不可信来源；模型置信度是模型自报值，不是校准概率。
- **GitHub**：公开 API 默认匿名访问；可选设置 `GITHUB_TOKEN` 提高配额。
- **VNDB**：审核游戏时按游戏名称查询公开 VNDB API。仅当标题与候选名称或别名规范化后精确匹配时才采用结果；服务不可用时保留人工抽取字段。

## 数据源配置

在 `/admin/sources` 新建来源。后端按 `kind` 解析 `config`：

```json
{"name":"某汉化组 GitHub","kind":"github_releases","config":{"repo":"owner/repo"},"enabled":true}
```

```json
{"name":"公开补丁 RSS","kind":"rss","config":{"url":"https://example.org/feed.xml"},"enabled":true}
```

支持采集的类型为 `github_releases`、`rss` 和 `atom`。RSS/Atom 必须使用 HTTPS；抓取会校验公网 DNS 地址、固定解析结果、禁用重定向并限制 Feed 为 2 MiB，以降低 SSRF 风险。`manual`、`community` 只接收投稿，不进行轮询。

`website` 和 `telegram` 可登记以保留来源信息，但通用网页抓取和公开 Telegram 频道实时读取目前没有实现。Telegram Desktop JSON 历史迁移已实现，不等同于频道采集器。不要把这两种登记类型当作可抓取数据源。

## Telegram Desktop 历史迁移

在 Telegram Desktop 导出目标频道聊天记录，选择 JSON 格式。管理端打开 `/admin/import`：

1. 输入频道公开用户名，例如 `@example_channel`。
2. 选择导出的 JSON 文件（单次最多 45 MiB、5000 条消息）。
3. 导入后检查补丁页和搜索页中的索引。

导入过程为幂等操作：相同频道和消息 ID 再次导入会被跳过。历史文本保存在原始记录中；补丁标题取消息首行，源链接优先取消息中第一个可访问的 HTTP(S) 链接，否则回退到对应频道消息地址。历史消息关联到补丁，可在启用 Telegram 配置后手动编辑旧帖。

## 管理 API 摘要

管理 API 使用 `Authorization: Bearer <ADMIN_TOKEN>`：

- `GET /api/stats`
- `GET /api/sources`、`POST /api/sources`
- `GET /api/review`
- `POST /api/review/{id}/approve`、`POST /api/review/{id}/reject`
- `GET /api/jobs`
- `POST /api/import/telegram`，JSON 字段为 `{ "channel": "@example_channel", "export": { ...Telegram Desktop JSON... } }`
- `POST /api/publish/{patch_id}`

公开接口为 `GET /api/health`、`GET /api/games?q=...`、`GET /api/patches?q=...` 和 `POST /api/submissions`。管理端通过同源 Caddy 代理访问后端，不需要开放跨域访问。

## 本地开发

后端：

```sh
ADMIN_TOKEN="$(openssl rand -hex 32)" cargo run -p vn-patch-auto
```

开发服务器默认监听 `0.0.0.0:8080`，SQLite 默认创建在当前目录的 `vn_patch.db`。创建 `web/.env` 并按需设置 `BACKEND_ORIGIN=http://127.0.0.1:8080`，然后启动前端：

```sh
cd web
npm ci
npm run dev -- --host 0.0.0.0
```

前端开发服务器将 `/api` 代理到 `BACKEND_ORIGIN`。

## 测试与构建

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cd web && npm ci && npm run check && npm run build
```

GitHub Actions 会运行上述检查并构建后端、前端容器镜像，不会自动推送镜像或部署。

## 备份与恢复

SQLite 使用 WAL，备份前先停止后端，确保主库和 WAL 文件一致。先用 `podman volume ls` 找到 Compose 创建的 `vn_patch_data` 卷名，并准备一个专用备份目录。SELinux 主机上只给这个目录添加私有 `:Z` 标签：

```sh
mkdir -p /path/to/private-backups
podman compose stop backend
podman run --rm \
  -v <实际数据卷名>:/data:ro \
  -v /path/to/private-backups:/backup:Z \
  docker.io/library/alpine:latest \
  tar -czf /backup/vn-patch-data.tar.gz -C / data
podman compose start backend
```

将 `/path/to/private-backups` 替换为专用目录。恢复时停止后端，将卷中 `/data` 替换为备份内容后再启动服务。也应定期在隔离环境验证归档可读取。

## 范围说明

当前系统支持三种发布模式：人工审核后手动发布、人工审核后自动发布，以及可信来源中高置信度条目的自动审核与发布。站点专属爬虫、Telegram 实时频道采集器、下载文件内容检查、历史导出中的图片本地化和完整游戏/补丁编辑界面仍需后续扩展。Provider 接口和原始来源记录保留了接入位置；系统不会伪造尚未接入的第三方能力。

## 开源协作与许可证

贡献流程见 [CONTRIBUTING.md](CONTRIBUTING.md)，安全问题报告方式见 [SECURITY.md](SECURITY.md)。项目采用 MPL 2.0；许可证标识和官方文本链接见 [LICENSE](LICENSE)。
