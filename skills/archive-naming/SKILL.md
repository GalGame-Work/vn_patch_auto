---
name: archive-naming
description: vn_patch 归档文件与显示名的命名规范
when_to_use: 生成 plan.submit 的 project.canonical_name、archives.file_name 与发布显示名时
version: 1
---

# 命名规范

## 归档文件名
标准形式：

```
[汉化组] 作品名 补丁类型 v版本.zip
```

- 使用 `patch.name` 生成安全文件名，再按实际扩展名替换结尾（`.zip`、`.7z`、`.rar`、`.tar.gz`）。
- 文件名不得包含 `/`、`\`、`..`、控制字符、Windows 保留名（CON、PRN、AUX、NUL、COM1…）。
- 长度在 160 字符以内；超长时优先缩短作品名，不要删除版本号与组名。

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