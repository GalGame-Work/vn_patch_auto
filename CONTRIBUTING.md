<!-- SPDX-License-Identifier: MPL-2.0 -->

# 贡献指南

感谢你为 VN Patch 自动化聚合与发布系统贡献代码、文档或问题报告。

## 开发环境

- Rust stable 和 Cargo
- Node.js 22.17+ 与 npm
- Docker Compose 或 Podman Compose（仅容器验证需要）

首次开发前，在项目根目录运行 `cargo test --workspace`；在 `web/` 运行 `npm ci`。

## 提交修改前

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm --prefix web run check
npm --prefix web run build
```

涉及部署或容器的改动，还请运行 `podman compose config`（或 `docker compose config`），并在可用环境构建对应镜像。

## 变更建议

- 数据库结构变更应新增迁移文件，不要改写已发布版本的迁移。
- 更新 API 行为时，同步更新根目录 README 和受影响的前端文档。
- 不要提交 `.env`、管理员令牌、Bot/API 凭据、SQLite 数据库、Telegram 导出或用户提交的私人数据。
- 不要把尚未实现的数据源能力描述成可用功能；优先补充测试和明确的错误状态。

提交 Pull Request 时请说明改动目的、验证方式和已知限制。
