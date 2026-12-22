# VN Patch Web 前端

SvelteKit 3 + TypeScript 前端。使用 Node.js 22.17+ 和 npm。生产构建由 `adapter-node` 输出 Node.js 服务，容器默认监听 `3000`。SvelteKit 插件配置在 `vite.config.ts`，`#lib/*` 在 `package.json` 定义。

## 路由

| 路由 | 说明 |
| --- | --- |
| `/` | 首页与收录概况 |
| `/search` | 公开补丁/游戏搜索与线索投稿 |
| `/admin` | 管理概览 |
| `/admin/sources` | 查看并新增数据源 |
| `/admin/review` | 审核采集和投稿条目 |
| `/admin/games` | 检索游戏 |
| `/admin/patches` | 检索已审核补丁项目 |
| `/admin/agent` | 任务创建、轨迹、运行控制、审核与预览 |
| `/admin/publications` | 预览、二次确认发送和发布记录 |
| `/admin/history` | 清单文件或目录预览、批次、检索、同名和疑似重复、异常导出 |
| `/admin/import` | 导入 Telegram Desktop JSON 历史，核对候选并确认、修正或解除关联 |

管理 API 使用 Bearer `ADMIN_TOKEN`。令牌只存于当前标签页的 `sessionStorage`，关闭标签页后失效。公开搜索和投稿不需要管理员令牌。

## 本地开发

先在项目根目录启动后端，然后在 `web/` 运行：

```sh
npm ci
npm run dev
```

开发服务器默认把 `/api` 转发到 `http://127.0.0.1:8080`，可用 `BACKEND_ORIGIN` 覆盖。详细的后端启动和配置方式见根目录 README。

## 检查与构建

```sh
npm run check
npm run build
npm run preview
```

Docker 构建会使用 `package-lock.json` 执行 `npm ci`。`VITE_API_BASE` 是构建期变量；默认留空并通过同源 `/api` 访问后端。

## 当前范围

数据源编辑/删除，以及游戏和补丁的编辑操作尚未实现。网站专属抓取、Telegram 实时频道采集也未实现；`website` 和 `telegram` 来源类型目前只用于登记扩展信息。发布模式、API 和完整部署说明见根目录 README。
