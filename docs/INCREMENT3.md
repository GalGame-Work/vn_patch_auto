# 增量 3 清单异常调查

**截至 2026-12-22，已证实两份历史清单逐字节相同，两份种子描述的分发包不同。增量 3 实际包含的补丁仍待核验。** 未修改参考仓库、正式目录或频道关联。当前报告为 `metadata_only`，没有可以据此替换原清单的候选文件。

## 已核对的证据

参考 [GalGame-Work/vn_patch 固定快照](https://github.com/GalGame-Work/vn_patch/tree/bfd388fd0f736bb4fcc8a0471b7d582eba7d780d)。`VN合集归档增量2/Filelist.txt` 和 `VN合集归档增量3/Filelist.txt` 的 Git blob 均为 `de195c52cf43373fb4aee9792da28bc041b3fbc2`，原始文件 SHA-256 均为 `4dd67053e4293ea121917aa3b52c2aad9b15cbdd5fec842bf21cde7cc43d0a1f`。各 29 行，包含 27 个压缩文件，以及 `删除旧文件` 下的 `delete_list.txt` 和 `delete_old.py` 两个辅助文件。脚本名仅作清单证据，禁止执行。

| 种子元数据 | 增量 2 | 增量 3 |
| --- | ---: | ---: |
| 频道种子消息 | [#2150](https://t.me/vn_patch/2150) | [#2276](https://t.me/vn_patch/2276) |
| 第 1 卷字节 | 4,294,967,296 | 4,294,967,296 |
| 第 2 卷字节 | 1,618,974,014 | 2,548,546,016 |
| 其他文件合计字节 | 193 | 281 |
| 全部文件字节 | 5,913,941,503 | 6,843,513,593 |
| 每片字节 | 4,194,304 | 4,194,304 |
| 分片数 | 1,410 | 1,632 |

长度差异足以排除两个分发包完全相同。重打包、压缩参数、附加文件或内容更新都可能改变长度。单凭长度、时间和条目数无法确认哪份清单有误，更无法推出应补入哪些文件。此前实物读取已按要求中止，未完成整组分片核对，临时副本已删除。没有将未完整验证的字节作为证据。

### Telegram 线索

对 [248 条待核对记录](TELEGRAM_REVIEW.tsv) 的附件名和正文首行做 NFKC、大小写归一，去掉常见归档和卷后缀，与历史清单文件名比较。另只从 `[v数字]` 或 `[v数字&v数字]` 等完整编号字段取作品线索，避免将 `V1.0` 等版本号当成作品。相同作品仍可能对应其他语言、平台、署名和版本。

- 25 条命中共同历史清单。其中 21 条有名称候选，消息编号为 639、1528、1583、1604、1684、1893、2089、2101、2102、2107、2108、2109、2118、2119、2120、2121、2122、2125、2129、2134、2309。641、2077、2141、2741 仅有作品编号候选。
- 两条种子消息之间有 27 条状态为“无法匹配”的记录，消息编号为 2156、2160、2164、2167、2175、2182、2183、2185、2188、2189、2210、2211、2213、2216、2227、2236、2238、2239、2247、2248、2252、2253、2256、2259、2262、2274、2275。它们与上面 25 条的交集为零。
- 27 条记录与清单的压缩文件数相同，仅用于排序调查优先级。查找范围限于待核对表，缺席也不能证明文件不在库。没有据此指认归属或自动建立关联。

## 复现公开元数据

在项目根目录，`REF_REPO` 指向已包含上述提交的只读 Git 仓库或裸库。所有 `--dest` 必须是此前不存在的本地目录。脚本用 `git cat-file` 读取固定对象，禁用延迟拉取和替换对象，不连接 Tracker、Peer 或 Telegram。

```sh
python3 scripts/increment3.py --ref "$REF_REPO" --dest target/increment3-metadata
```

生成 `difference.json`，包括快照、清单摘要、两份种子所列路径和大小、分片计数、历史候选及种子间待核对记录。元数据模式不访问压缩卷，不生成 `Filelist.candidate.txt`。

## 使用离线核验包

可在构建机用 `python3 scripts/increment3.py --ref "$REF_REPO" --make-kit --dest target/increment3-check` 将 release 后端、核验脚本、比对用的四个历史对象、待核对表的四列、许可与说明打包。脚本内固定四个对象的 SHA-256。包不包含归档卷、凭据、配置、数据库或 Git 目录。只在受信机器间使用。生成时的 `--binary` 可以指定为存储端系统构建的兼容后端。

在存储所在机器的独立工作目录解包。先通过可信渠道核对压缩包摘要，再执行以下步骤。`SHA256SUMS` 用于检查包内文件的传输完整性。离线包不依赖 Git 或联网安装服务。接收和解码需要与构建时匹配的 Linux 架构、glibc、libstdc++、libgcc、liblzma 和 libbz2，以及 `openat2`、Landlock ABI 3 和 seccomp。

```sh
tar -xzf increment3-offline.tar.gz
cd increment3-offline
sha256sum -c SHA256SUMS
python3 scripts/increment3.py --snapshot snapshot.json --dest metadata-check
```

以上命令只校验工具包和历史元数据。确认下节的本机目录、凭据来源和剩余空间后，离线包用以下命令做完整核验。`LOCAL_RESULT` 必须为新的本地目录，避免使用相对路径指向源目录。

```sh
python3 scripts/increment3.py --snapshot snapshot.json \
  --local-source "$LOCAL_SOURCE" --credential-file "$CREDENTIAL_FILE" \
  --dest "$LOCAL_RESULT"
```

## 仅在存储所在机器核对实物

此步骤会本地完整读取数据并在独立临时目录复制分卷和展开文件。**禁止将 ZeroTier、SMB、NFS 或其他远程挂载传入脚本。** 先在存储所在 Linux 主机准备本地只读源目录、独立本地输出盘、固定 Git 快照或离线包、Python 3.11+、`findmnt` 和符合 [隔离要求](DEPLOYMENT.md#隔离区上线检查) 的 release 后端。预留两卷原件约 6.4 GiB、最多 32 GiB 嵌套输出及数据库等额外空间。建议至少 45 GiB 可用。离线阶段无需模型、VT 或 Bot 密钥。

1. 确认 `LOCAL_SOURCE` 是含原种子全部四个文件的本机目录。`CREDENTIAL_FILE` 仅指向已明确给出的单行 UTF-8 凭据文件，不能把密码填入命令行。输出 `LOCAL_RESULT` 位于源目录以外。
2. 脚本先按种子文件顺序流式核对全部 SHA-1 分片，包括跨文件边界和最后的短片。逐卷独立计算 SHA-256，后端再次接收对照。种子中的 MD5 文件作为分片内的数据核验，不执行其中的路径或命令。分片匹配代表与固定种子一致，无法证明发布者身份或程序安全。
3. 临时后端只监听回环地址，使用临时数据库、沙箱和随机管理员令牌。凭据只用于本次分析。外层完整性与可读性成功后，每页 200 项读取清单，核对总数。仅第一层普通文件进入候选清单，嵌套层失败保留警告。任何不确定结论都需复核。

使用完整项目和参考仓库时，对应命令为

```sh
python3 scripts/increment3.py --ref "$REF_REPO" \
  --local-source "$LOCAL_SOURCE" --credential-file "$CREDENTIAL_FILE" \
  --binary target/release/vn-patch-auto --dest "$LOCAL_RESULT"
```

成功会产生 `Filelist.candidate.txt` 与 `difference.json`。后者标记 `candidate_only`，包含卷摘要、实测外层清单、完整性、嵌套覆盖、警告、指纹、与两份历史清单各自的 `added`、`missing`、`shared` 多重集以及 `measured_review_candidates`。只把路径分隔符统一为 `/` 进行清单差异比较，保留原始文件名和重复次数。另行逐项核对平台、版本、署名和原帖，不自动修订历史。

**回传前检查这两份结果是否含不宜分享的文件名或路径。** 只需获准分享的摘要与候选清单，无需提供原卷、密码文件、数据库或完整频道导出。没有对应实物时，可运行 `python3 scripts/verify_phase2.py --increment-fixture` 验证三卷合成加密 RAR 与 202 个跨页条目的处理流程，不能将其结果用于历史判定。
