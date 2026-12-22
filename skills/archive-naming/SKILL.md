---
name: archive-naming
description: vn_patch 归档文件与显示名的命名规范
when_to_use: 生成 plan.submit 的 project.canonical_name、archives.file_name 与发布显示名时
version: 2
---

# 命名规范

## 归档文件名
NAS 候选名采用历史清单的常见顺序，保留原题、日文字符和全角标点。

```
[品牌][游戏发售日]游戏原题[v编号][平台][汉化组&V版本][汉化发布日期][语言].partN.扩展名
[0verflow（オーバーフロー）][20050428]SchoolDays HQ[v14][Windows][School Days汉化组×个人汉化][20110623][CHT].rar
```

- 日期使用 YYYYMMDD。多作品如 `v1&v2`，平台用 `&`，联合署名用 `×`，语言如 `CHS`、`CHT`、`CHS&CHT`。没有版本时省略 `&V版本`，未分卷时省略 `.partN`。保留真实格式，不通过改后缀转换格式。
- `patch.name` 的 `file_name` 仅供 ZIP 暂存。正式候选取 `nas_file_name`，传入 `brand`、`released`、`work_title`、`vndb_id`、`platform`、`group_name`、`patch_date`、`language` 和 `format`，按证据传 `version`、`volume_no`。结果为空或字段冲突时请求人工核对，不能猜测。
- 文件名不得包含 `/`、`\`、`..`、控制字符、Windows 保留名（CON、PRN、AUX、NUL、COM1…）。
- 保留原始文件名、来源、文件摘要及每次变更记录。超长或存在歧义交给人工。审核前禁止覆盖 NAS，当前只能读取配置的根目录，正式整理与回滚留到 Phase 5。

## 补丁项目名
`project.canonical_name` 用于稳定身份与去重：作品名 + 汉化组 + 补丁类型，不包含下载站广告、日期或“最新版”。
同一项目的新版本通过 `patch_versions` 增加，不新建项目。

## 补丁类型标签
- `full_text`：全文本汉化
- `interface`：仅界面汉化
- `partial`：部分汉化
- `integrated`：整合/集成/重制版
- `other`：无法归入以上类型但确为补丁

## 版本与适用版本
- `version.version`：来源声明的版本号，去掉前置 `v`，保留 `1.2.3` 形式。
- `version.applies_to`：人类可读的适用版本，如 `Steam 1.0.3`、`DLsite 初回版`。
- 不要用日期代替版本号；没有版本号时留 null。

## 身份原则
URL 不是补丁身份。身份 = 作品 + 补丁项目 + 版本 + 内容哈希。
转载来源只作为证据，不改变命名。
