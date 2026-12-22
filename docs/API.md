# 接口说明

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

`GET /api/history/telegram?q=作品&offset=0&limit=10` 按正文、原帖 URL 或附件名检索各帖的最新版本，最多每页 30 条。`id` 是本地历史版本编号，`external_id` 是频道消息号。原帖附件名 `attachment_name` 和回复目标 `reply_to_message_id` 均可为空，`file_name` 是人工关联的清单记录名。`analysis.status` 分 `clear`、`candidate`、`unmatched`。`analysis.total` 为候选总数，`candidates` 展示前 20 个及分数、依据、清单记录编号与来源。两种导入顺序均可，读取时按当前清单重新计算。

| 依据 | 分值 |
| --- | ---: |
| 原帖附件名或独占一行的文件名与清单全名一致 | 10 |
| 清单去掉卷号和扩展名后，与首条归档标题 / 后续归档标题一致 | 12 / 6 |
| 上述两项中有任一项仅在统一全半角后才一致 | 合计扣 1 分 |
| VNDB 编号 | 6 |
| 已审核作品的相同来源 URL | 5 |
| 正题 / 同 ID 的其他标题或别名 | 4 / 3 |
| 署名、版本、平台、消息日期与汉化日 | 3、2、1、2 |
| 标题中的发售日、汉化日、语言一致 | 2、3、1 |
| 附件名中的标题相符、卷号相同 | 2、4 |
| 作品或补丁字段冲突、附件标题或卷号待核对 | −6、−4 |
| 正文嵌入文件名、多条归档标题或通知 | 0，只保留线索 |

比对时先从原始路径取文件名，再统一字母、数字、标点、空格和片假名的全半角，并用 NFC 合成浊音等组合字符。`Can／need` 与 `Can/need` 署名相同，`Canneed` 仍有区别。整条标题和文件名的比对保留大小写和标点，`reasons` 区分逐字一致和统一全半角后一致。若两行只在字形宽度上不同，逐字一致者优先，但一分之差不足以判为明确。原文、文件名、原始链接和清单逐字去重口径不变。

归档标题按清单字段解析。遇到结构化标题时，按对应的 VNDB 编号找候选，逐项核对标题、署名、版本、平台、语言、日期及附加字段。正文中的旧版说明不会填入 `NO DATA`。自由文本可通过标题、别名、附件、明确编号或已审来源召回。短英文名须在首行单独成词。带卷号附件可按标题和卷号检索。仅附件名近似、多个归档标题、删除通知或正文嵌入的文件名都不足以判定明确匹配。回复关系只作线索。

`.torrent` 附件没有结构化归档标题和独立 VNDB 编号时，只保留分发说明。此时 `analysis.status` 为 `unmatched`，`total` 为 0，`analysis.note` 说明原因。种子消息即使含独立作品编号也最多生成候选。合集分发与单个补丁发布分开核对。

明确匹配要求无已识别冲突，且命中带有作品编号的完整文件名，或同时满足编号或来源、署名、以及版本/标题/别名/日期中的一项。若存在次名还要求领先至少 2 分。缺少独立来源链接证据时不加分。评分仅解释检索排序，不构成审核、库存或发布结论。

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
- Native 与 OpenCode 通过同一权限网关使用 `history.search`，参数 `q`、`vndb_id`、`version`、`limit`、`offset`，默认 5 条，上限 10 条。返回清单引用和警告。`telegram.search` 支持按标题、正文和附件名检索，返回消息证据、原始日期、采集时间、链接、附件名与回复编号。历史引用不能冒充 `plan.submit` 的来源证据 ID。
- OpenCode 回调 `POST /api/mcp/{task_id}`，使用独立 Bearer `AGENT_MCP_TOKEN`。适配器在注册 MCP 时附带 `X-Run-Id`。每次领取生成新的运行标识，过期运行不能调用工具。`agent.finish` 是 Native 循环的结束指令，不计为业务工具调用。

## 文件隔离区

以下接口均要求管理员 Bearer 令牌。先在 `/admin/artifacts` 创建独立任务或从已有任务进入。不要在 URL、任务目标、指令、文件名、日志或复核意见里传递凭据。

| 请求 | 参数与返回 |
| --- | --- |
| `POST /api/artifacts` | JSON `{}` 创建暂停的调查任务，返回 `task_id`。可选 `goal`、`runtime`，后者取 `native` 或 `opencode`。需要 Agent 时再恢复任务 |
| `GET /api/artifacts` | `task_id`、`analysis_id`、`offset`、`limit`、`q`、`active` 可选。缺省列原件，给出分析编号则列内部条目。`active=true` 筛重点文件。每页默认 30，最多 200，返回 `items`、`total`、`scanner` 等 |
| `GET /api/artifacts/{id}` | 重新读取并校验文件，返回原名、来源、时间、父编号、深度、哈希、静态 `metadata`、`manifest`、`coverage`、`scan`、`permission` 与 `review`。目录无哈希。大文件请求可能耗时较长 |
| `POST /api/artifact-upload/{task}?name=...` | `name` 按 UTF-8 URL 编码。单文件原始字节流，附准确的 `Content-Length`，不使用 multipart，不接受 `Content-Range`。每卷一次，成功返回作业 `id` 与 `result.id`。`patch_test=true` 仅限主动授权的无害差分测试输入 |
| `GET /api/artifact-nas?q=...` | 显式枚举配置的只读目录，最多遍历 6 层、50000 项，最多返回 100 个候选。检查 `ok`、`error`、`data.truncated` 及 `data.items` 中的 `root`、`path`、`size_bytes`。目录遍历本身也可能产生网络流量 |
| `POST /api/artifact-jobs` | 创建接收、分析或差分作业，返回 `id`。任务和作业有不同的编号与状态 |
| `GET /api/artifact-jobs?task_id=...` | 最近 100 个作业。`progress` 为字节，`expected` 可能为空，`error`、`result` 包含失败信息或分析摘要。`state=complete` 时仍需检查 `result.complete` |
| `POST /api/artifact-jobs/{id}/{action}` | `pause`、`cancel`、`resume`。暂停和取消异步清理。管理端作业恢复时从头处理，本地上传需重选，Agent 作业由原任务重跑 |
| `POST /api/artifacts/{id}` | 检测和复核决定。返回当前检测状态，后续通过详情读取。操作依据记录在 `GET /api/tasks/{task_id}` 的事件中 |

### 作业请求体

```json
{"operation":"nas","task_id":"<任务编号>","root":0,"path":"子目录/示例.part1.rar"}
```

`download` 使用公开 `url` 和可选的 `name`。NAS 和下载均完整复制原件。另一个分卷单独创建接收作业。得到每个作业的 `result.id` 后按卷序提交。

```json
{"operation":"inspect","task_id":"<任务编号>","ids":["<首卷文件编号>","<第二卷文件编号>"]}
```

只在此管理请求的专用 `credential` 字段传入已明确提供的密码，最多 1024 字节，不能含 NUL。重启后需重新提供。完整性失败不会提交子文件。嵌套部分失败时可以用相同原件组发起新的 `inspect`，旧记录保留。单个独立归档使用只有一个元素的 `ids`。

`patch` 使用 `action=create` 或 `apply`，`target_path` 指向旧文件，`patch_path` 分别指向新文件或差分文件，均传本任务文件编号或沙箱相对标识。`apply` 还需 `expected_sha256`。参见 [差分工具](ARCHIVE_ANALYSIS.md#差分工具)。

### 授权和复核

```json
{"action":"hold","sha256":"<当前文件的实测 SHA-256>","reason":"说明与文件类型不一致，等待复核"}
```

`hash` 只准查询，`public` 要求整组分析完整、不含疑似凭据、单文件不超过 650 MB，并单独设置 `confirm_public_upload=true`，允许查询未命中后一次公开上传。`none` 撤销授权。`hold`、`reject`、`reviewed` 仅改变人工状态。上述操作均需正确摘要和非空理由，理由最多 1024 字节。`retry` 使用现有授权申请检测，不新增权限。有效报告可复用。详见 [检测与放行规则](SECURITY_SCANNING.md)。

### Agent 工具边界

`artifact.list` 查任务原件，`artifact.download` 接收公开下载，`archive.inspect` 读取 `id`、`path` 或有序 `ids`。`archive.manifest` 查文件及组摘要，`archive.entries` 按 `analysis_id`、`q`、`offset`、`limit` 分页，默认 8 条、上限 12 条。`artifact.detail`、`scan.report`、`scan.request` 按 `id` 调用。服务端从运行上下文取任务编号。Agent 无授权、密码输入、任意文件读取、审批或发送工具。`duplicate.check` 接受实测 `fingerprint` 召回候选。`binary_patcher.run` 还提供静态 `info`。

`plan.submit` 需要原始来源证据和完整分卷组的 `storage_path`。`artifact_blocked` 表示文件身份、分析、授权、检测或复核存在阻断。`planned_plan` 只记录输入，可信结果在 `normalized` 中。正式清单由后端写入，分卷文件各自入库，内部条目关联首卷。旧 `/api/review/{id}/approve` 和 `/api/publish/{id}` 共用同样的批准和发布检查。
