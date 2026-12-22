# Phase 1 接口说明

下列管理端点需 `Authorization: Bearer <ADMIN_TOKEN>`。请求、响应均为 JSON，错误响应通常含 `error`。管理请求体上限 50 MiB。浏览器直接向 Rust 上传文本，不传可由服务器打开的本地路径。公开检索和历史检索分别授权，公开接口不返回历史原文。

## 清单

`POST /api/history/import` 一次接收 1 至 100 份清单。省略 `dry_run` 默认只预览，明确传 `false` 才写库。示例使用合成名称。

```json
{
  "dry_run": true,
  "lists": [
    {
      "source": "示例/Filelist.txt",
      "batch": "示例",
      "content": "[厂牌][20100102]作品[v12][Windows][甲组&V1.2][20240229][CHS].rar\n说明.txt\n"
    }
  ]
}
```

- 来源和批次必填，上限分别为 1024、512 字节。单次最多 50,000 条非空行，每行最多 8192 字节。空清单、含 NUL 或同请求重复键会导致整批失败。可解析性异常会以证据行保存。
- `stats` 按本次输入的全部非空行统计，`unique_names` 只统计去重后的压缩文件名。两者包含 `records`、`archives`、`formats`、`statuses`、`single_id`、`multiple_ids`、`volumes`。`distinct_vndb_ids`、`volume_sets` 也是本次输入口径。`inserted` 是本次真正新增的行数。
- `lists[]` 返回清单标识、来源、批次、摘要、是否已有 `existing`、统计、前 3 行样本和异常行 `issues`。逐行保留行号、原文、文件名、字段与问题。写入使用单一事务，重复请求跳过相同键，详见 [口径](ARCHIVE_FORMAT.md)。
- `GET /api/history/batches` 返回已保存的清单数组，含 `id`、`batch`、`source`、`list_digest`、`stats`、`imported_at` 和相同清单摘要出现次数 `copies`。
- `GET /api/history/entries` 返回 `{total,items}`。例如 `?vndb_id=v14` 查询作品的全部清单版本，`?q=汉化组&version=V1.0` 查对应署名和版本，`?filter=issues&list_id=1` 查指定清单异常。不同筛选项取交集。

| 查询参数 | 含义 |
| --- | --- |
| `q` | 文件名或来源路径包含文字，可输入标题、组名、平台等 |
| `vndb_id`、`version` | 精确匹配单个 VNDB ID 或版本标记，忽略 ASCII 字母大小写 |
| `list_id` | 来自批次接口的清单编号 |
| `filter` | 省略为全部，`issues`、`unparsed`、`duplicates`、`similar`、`volumes`、`auxiliary` 分别筛选异常、无法解析、同名、疑似重复、分卷、辅助记录 |
| `limit`、`offset` | 默认 30 条，最多 200 条，从 0 开始 |

结果含清单与行编号、`raw_line`、`file_name`、`format`、`status`、`fields`、`volume_set`、`volume_no`、`copies`、`similar`。`evidence` 固定为 `list_only`。导出可分页读取 `filter=issues`，每行一个 JSON 对象，或在导入时使用脚本 `--issues`。

## Telegram Desktop 与人工关联

`POST /api/import/telegram` 请求形如 `{"channel":"@example","export":{"messages":[{"id":1,"text":"【甲组】作品 https://vndb.org/v12"}]}}`。公开用户名长度 5 至 32，仅字母、数字、下划线。一次最多 5000 条。服务消息、无有效正整数编号、原始 JSON 未变化的消息计入 `skipped`，新增或变更计入 `imported`，`published_to_channel` 恒为 `false`。纯文本、富文本、实体链接、原始导出及日期保留在本地。没有日期时留空。修改链接但不改正文也会生成新历史版本。

`GET /api/history/telegram?q=作品&offset=0&limit=10` 返回最新消息，最多每页 30 条。`id` 是本地历史版本编号，`external_id` 是频道消息号。`analysis.status` 分 `clear`、`candidate`、`unmatched`。`analysis.total` 为候选总数，`candidates` 展示前 20 个及分数、依据、清单记录编号与来源。两种导入顺序均可，读取时按当前清单重新计算。

| 依据 | 分值 |
| --- | ---: |
| 完整文件名 | 10 |
| VNDB 编号 | 6 |
| 已审核作品的相同来源 URL | 5 |
| 正题 / 同 ID 的其他标题或别名 | 4 / 3 |
| 署名、版本、平台、消息日期与汉化日 | 3、2、1、2 |
| 检测到编号、署名或版本冲突 | −6 |

至少有文件名、作品编号、标题、别名或已知来源链接才召回。明确匹配要求无已识别冲突，且命中完整文件名，或同时满足编号或来源、署名、以及版本/标题/别名/日期中的一项。若存在次名还要求领先至少 2 分。缺少独立来源链接证据时不加分。评分仅解释检索排序，不构成审核、库存或发布结论。

`POST /api/history/telegram` 提交人工决定。例如以下请求将一条消息关联到清单记录 42。

```json
{"message_id": 7, "event_id": 0, "entry_id": 42, "reason": "已逐项核对原帖署名、版本和分卷"}
```

`message_id` 取列表中的本地 `id`，`event_id` 必须使用当前决定编号，尚未处理时为 0。`entry_id` 为压缩文件记录编号，允许人工填写候选以外的编号。改选其他编号即修正，传 `null` 解除。每次都需理由，返回新 `event_id`。消息或决定已变化返回 HTTP 409，刷新后重新核对。`history_link_events` 追加保存当时的候选分析、选择、理由和时间。当前一个消息版本只保留一个有效指向，消息修订不会自动沿用旧决定。

## 任务和公开数据

- `GET /api/catalog/stats` 只统计有可见版本的公开作品和项目。`GET /api/games`、`GET /api/patches` 仅展示已批准或已归档项目及可见版本。`GET /api/stats` 保持管理鉴权。
- `POST /api/tasks` 可指定 `runtime` 与 `model`。显式模型优先，再选择相应运行时的配置。任务锚定证据修订。同参数、同修订重复请求复用任务，重新运行用 `POST /api/tasks/{id}/rerun`。
- `plan.submit` 在事务内保存方案、文件实测信息、修订、审核单和成功调用。Runtime 收尾后任务进入 `waiting_review`。`GET /api/reviews?state=pending` 仅列出此类任务。运行中、暂停、取消、过时或已处理的审核请求被拒绝。已提交方案遇到收尾错误仍交人工，见事件和任务错误。
- `POST /api/reviews/{id}/approve` 或 `reject` 可带 `corrections`、`instructions`、`reviewer`。批准时复核新方案的归档哈希，同事务保存实体、审核结论与预览。`POST /api/publications/{id}/publish` 单独发送。`POST /api/publish/{id}` 旧入口只能使用已审核版本现有预览。Agent 没有审批或发送工具。
- Native 与 OpenCode 通过同一权限网关使用 `history.search`，参数 `q`、`vndb_id`、`version`、`limit`、`offset`，默认 5 条，上限 10 条。返回清单引用和警告。`telegram.search` 返回消息证据、原始日期、采集时间与链接。历史引用不能冒充 `plan.submit` 的来源证据 ID。
- OpenCode 回调 `POST /api/mcp/{task_id}`，使用独立 Bearer `AGENT_MCP_TOKEN`。适配器在注册 MCP 时附带 `X-Run-Id`。每次领取生成新的运行标识，过期运行不能调用工具。`agent.finish` 是 Native 循环的结束指令，不计为业务工具调用。
