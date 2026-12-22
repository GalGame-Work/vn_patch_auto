# Phase 2 验收报告

2026-12-22，分支 `feat/phase2-artifact-analysis`，基线 `e658c631b2dec4b670459cce720550308cc0cf74`。收尾时复查远端 `main` 指向同一提交。开发、隔离环境和离线验收已完成。**真实 VirusTotal 服务与增量 3 实物仍待验证**。当前不能确认增量 3 的实际归属，也没有真实样本的安全结论。

管理入口为 `/admin/artifacts`。操作与限制见 [归档静态分析](ARCHIVE_ANALYSIS.md)、[检测与授权](SECURITY_SCANNING.md)、[增量 3 调查](INCREMENT3.md)、[管理接口](API.md#文件隔离区) 和 [部署说明](DEPLOYMENT.md)。

## 验收范围

| 项目 | 实际执行 | 结论与边界 |
| --- | --- | --- |
| 网络接收 | 后端通过 HTTPS 下载[固定公开 RAR4 向量](https://raw.githubusercontent.com/ttys3/unrar.rs/e9c3101e412a472783c4f44ac4defcf98a0b35b3/data/version.rar)，87 字节，读取 11 字节内容 | 原件 SHA-256 `2c595ee9aaea2c837bd0e11a659b9b62b46251f18ab7b6675748da0fadd34460`。拒绝回环下载、含令牌的查询参数及非法管理令牌 |
| 本地与只读导入 | 浏览器多选逆序分卷、51 MiB 原始上传、本机临时只读源、大文件中断和重启 | 三类大小限额、越界路径、符号链接、硬链接、FIFO、跨任务访问有拒绝用例。未向正式 NAS 写入 |
| 归档与内容 | 公开 RAR4、自制 RAR5、7Z、ZIP、ZIP64、TAR 及 GZ/XZ/BZ2。RAR、7Z 和 ZIP 实际分卷，缺首卷、缺中间卷、乱序、密码缺失、错误、正确、嵌套补充凭据 | 正常包生成实测清单。拒绝损坏、截断、路径穿越、特殊文件、大小写与 NFKC 冲突。超深嵌套保留不完整状态，超压缩比阻断。未覆盖所有旧式 RAR 分卷、非标准算法或多层不同密码 |
| 静态线索 | 自制 MZ 加 ZIP、构造 PE/DLL、安装器字符串、脚本、XP3、Ren’Py、编码样本、README 与敏感声明 | 只测试静态识别、限长显示和脱敏。未验证真实安装行为、数字签名信任链或所有编码的识别准确率。未运行任何样本内容 |
| 检测 | 本地 HTTP 替身、构造引擎证据和 SQLite 队列 | 验证无授权零请求、未知哈希、一次性授权、上传、轮询、恢复、配额、并发合并、授权撤销、缓存、过期重查、摘要不符、统计冲突、缺结果、超时与可疑分类。未对真实 VT 查询或上传 |
| 审核与发布 | 合成来源、实测归档、测试库注入报告和本地模型替身 | 假 `manifest`、假条目、缺卷、内容替换、失效报告及人工阻断均不能绕过门禁。验证并发审核、事务回滚、审批后预览、发送前再核查。没有真实发布 |
| 旧库升级 | 从 SQLx 迁移 0003 的临时实库升级到 0007，连续运行迁移两次，执行外键检查 | 旧可见版本保留，历史频道导入隔离，旧待审单缺证据时批准失败。未操作生产数据库 |
| 双运行时 | 真实 Native 及镜像内 OpenCode 2.4.6，共用回环模型替身和两个同时存在的任务 | 两者实际调用 `artifact.list`，只能看到本任务原件，审计可查。模型故意不提交方案，两任务终态均为 `failed` 且无审核单，符合负向用例。未调用商业模型 |
| 容器与管理端 | Podman 构建、启动前后端镜像，丢弃全部 capabilities，开启 no-new-privileges，限制 256 个进程。容器内解析 ZIP、完整 RAR4 并拒绝截断 RAR4，核对镜像内 UnRAR 声明 | 每次解码都要求 Landlock、seccomp 及读系统文件、写文件、创建套接字三项负向自检通过。Chromium 实测逆序分卷、目录树、父子跳转、文本转义、无密钥禁用检测及复核。1280 和 390 像素下页面宽度分别为 1280 和 390。浏览器脚本模拟同源反向代理，未覆盖生产 Caddy、TLS 和真实域名 |
| 增量 3 | 固定快照与 248 条真实历史待核对记录，合成加密三卷和 202 个文件的存储端流程 | 候选清单、跨页条目、逐件摘要、跨文件种子分片和差集一致。真实数据仅得出[公开元数据结论](INCREMENT3.md)，无实物候选清单 |

## 大于 4 GiB 的流式验收

本次在本机临时目录生成无压缩 ZIP64，每块写入实际数据，完整读写并分别用 Python 独立计算原件和内部文件 SHA-256。使用 release 后端，验收脚本的工作进程地址空间限制为 2 GiB。以下为最后一轮结果。耗时包含作业排队与状态轮询，受页缓存、文件系统和同时运行的其他检查影响。

| 测量项 | 结果 |
| --- | ---: |
| 原件 | 4,295,098,599 字节 |
| 内部 `large.dat` | 4,295,098,367 字节 |
| 从暂停恢复并从头接收 | 5.004 秒 |
| 分析与重新验哈希 | 8.543 秒 |
| 后端与子进程合计采样峰值 RSS | 32,751,616 字节，约 31.23 MiB |
| 隔离目录文件分配空间采样峰值 | 8,590,200,832 字节，约 8.00 GiB |
| 取消时作业已处理 | 60,555,264 字节，临时目录已清理 |
| 暂停时作业已处理 | 103,809,024 字节，临时目录已清理 |

每 50 毫秒采样进程树 RSS 和 `st_blocks × 512`，硬链接按设备号和 inode 去重。采样值可能漏掉短时峰值，不含测试脚本、系统页缓存、输入副本、数据库及 WAL。在同一磁盘复现需另预留源文件和余量，建议至少 15 GiB。此结果不代表网络吞吐、实际 NAS 延迟或高字典压缩包内存需求。

独立重启用例在 384 MiB 合成输入开始写入后对本次启动的临时服务发出 SIGKILL。使用原数据库和隔离目录重启，最终仅保留一个 402,653,184 字节的完整对象，和源摘要相同，无残留半件。

## 自审中修复的问题

- UnRAR 在解码完全部普通文件后可能将截断的服务头或尾部块当成正常结束。复现时删除 1 或 80 字节仍得到 `integrity=true`。增加独立的物理卷头部复查后，删去 1、8、80 字节的 RAR5，删去 1 或 32 字节的加密 RAR5 和截断的 RAR4 均被拒绝。失败输出删除。代价是部分没有显式结束块的旧包也会被拦截。
- 同摘要缓存可能掩盖新任务未授权。现按文件核查授权、请求状态及有效报告，审批和发送前都重新读取实物。公开上传还需整组完整分析，授权与实际消耗时各检查一次。复核不能把引擎结论改成未检出。
- 核验原件组合、嵌套失败清理、NAS 文件替换、目录起点链接、疑似凭据内容、代理错误和敏感地址。限制枚举层级及数量。说明文本只作为不可信证据，检测返回按提供方与实测摘要绑定。
- Binary-Patcher-Rs 的真实参数是位置参数。核对[上游固定提交](https://github.com/100pangci/Binary-Patcher-Rs/tree/5decc68c55104d198bee77088730505d96e759f6) 的 `--help` 后，在隔离环境使用 1.4.0 的 `--mode stream create` 和 `apply`。10,003 字节旧文件生成 37 字节差分，恢复 10,007 字节，逐字节一致。错误期待摘要和非法差分均失败。挂起本次启动的真实子进程触发 3 秒超时，确认进程退出且输出目录清理。上游无 `info` 命令，`info` 由后端静态检查 HDiff 标记。

## 复现步骤

本轮主机为 Linux x86-64，Rust 1.100.0、Python 3.15.3、Node.js 24.22.3、Podman 6.2.1。前端镜像用 Node 22。归档测试需要支持 Landlock ABI 3、`openat2` 和 seccomp 的内核。普通单测无需 VT、Telegram、模型或 NAS 凭据。

| 工程检查 | 本轮结果 |
| --- | --- |
| `cargo fmt --all -- --check` | 通过 |
| `cargo clippy --workspace --all-targets -- -D warnings` | 通过 |
| `cargo test --workspace` | 60 通过，0 失败，1 个仅供隔离子进程调用的入口默认忽略 |
| `cargo build --release --locked` | 通过 |
| `python3 -m unittest discover -s scripts` | 6 通过 |
| `web/` 下依次执行 `npm ci`、`npm run check`、`npm run build` | 通过，Svelte 检查 0 错误、0 警告 |

### 合成矩阵与差分

从项目根运行。合成样本需要 `rar`、`7z`、`zip`、`pexpect`，大文件监测和超时测试需要 `psutil`。本次使用 `pexpect 4.9.0` 与 `psutil 7.2.2`。按许可自行准备 RAR 命令行工具，生产后端不调用该工具。`RAR4` 指向上表固定向量，`PATCHER` 指向从指定提交构建的可信可执行文件绝对路径。使用临时工作区，不启用 Python 的 `-O` 优化。

```sh
cargo build --release --locked
python3 scripts/verify_phase2.py --rar4 "$RAR4" --patcher "$PATCHER"
python3 scripts/verify_phase2.py --patcher "$PATCHER" --patch-timeout
python3 scripts/verify_phase2.py --restart
python3 scripts/verify_phase2.py --big
python3 scripts/verify_phase2.py --increment-fixture
```

省略 `--rar4` 或 `--patcher` 会跳过相应检查。仅 `python3 scripts/verify_phase2.py --public-rar4` 主动访问公开向量站点，其余矩阵不依赖外部 API。真实增量核验另见 [离线包说明](INCREMENT3.md#使用离线核验包)。本次生成的核验包约 6 MB，Linux x86-64、glibc 2.39+。在项目目录外解包，校验 11 个文件，离线生成的元数据报告与直接读取 Git 快照的结果逐字节相同，再运行加密分卷合成测试通过。实际存储主机的兼容性待确认。

### 镜像与界面

```sh
podman build --network=host -t localhost/vnp2-backend .
podman build --network=host -t localhost/vnp2-web ./web
python3 scripts/verify_runtime.py
npm install --prefix target/phase2-browser --no-save playwright-core@1.66.1
NODE_PATH="$PWD/target/phase2-browser/node_modules" CHROMIUM=/usr/bin/chromium-browser node scripts/verify_web.cjs
```

按本机实际 Chromium 路径设置 `CHROMIUM`。脚本使用临时令牌和独立容器，测试结束清理容器与临时卷。运行时脚本为回环模型使用主机网络，浏览器脚本把两个容器端口映射到回环；归档子进程仍禁止网络。生产配置见 [部署与升级](DEPLOYMENT.md)。

## 仍需的外部材料

1. 增量 3 的真实核对只需在存储所在机器运行后，提供允许分享的 `difference.json` 和 `Filelist.candidate.txt`。已按要求中止此前的跨站点读取，清理临时副本，后续不访问该挂载。不要回传归档、密码或密钥。
2. 真实检测需确认合规账户、后端密钥配置位置和允许查询 SHA-256 的无害样本范围。公开上传为可选独立授权。无授权时保持关闭。真实大文件上传 URL、服务配额、超时和响应类型仍需核实。
3. 可选提供允许本地分析的无害旧式 RAR4 分卷、非标准自解压包及不同编码的真实说明样本。静态特征有漏识别风险。未明确授权不得送检，程序与安装器始终不执行。
