---
name: release-classification
description: 补丁类型与发行版分类规则
when_to_use: 填写 plan.submit 的 classification 与 patch_type、需要区分标准版与体验版时
version: 1
---

# 分类规则

## 收录声明（必须全部为 true）
`plan.submit` 的 `classification` 必须明确：
- `is_patch = true`
- `excludes_game_body = true`
- `excludes_trial = true`
- `excludes_ai_only = true`

这些不是“模型信心”，而是确定性策略声明。任一为 false，工具会拒绝提交。

## 补丁类型
| 类型 | 含义 | 证据 |
| --- | --- | --- |
| `full_text` | 全文本汉化 | 来源声明、README、条目覆盖剧情脚本 |
| `interface` | 仅界面/UI 汉化 | 来源声明“界面汉化”、条目以 UI 资源为主 |
| `partial` | 部分汉化 | 声明“部分/序章/线路汉化” |
| `integrated` | 整合/集成/重制 | 声明整合版、包含额外修改 |
| `other` | 其他补丁 | 确为补丁但无法归类 |

## 发行版
- 标准版：正式发售的 PC/主机版本。
- `trial` / `demo`：体验版、试玩版；不归档。
- 多语言发行版：记录 `version.applies_to` 与可选 `release_vndb_id`。
- 补丁只适用于特定补丁基线（如“基于官方 1.02”）时，写入 `applies_to`，不要猜。

## 置信度
`confidence` 只用于排序和自动策略阈值，不能替代确定性校验。证据不足时降低置信度，并在 `notes` 写明缺失项。