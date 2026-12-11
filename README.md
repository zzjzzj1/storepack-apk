# StorePack APK

<!-- android-summary-start -->

StorePack APK 是面向 Android 应用商店全量分发的无损压缩库。服务端利用 APK 内已有的 DEFLATE 结构压缩下载包，客户端多线程流式还原，输出与原始签名 APK 逐字节一致。在 20 款应用上，0.5.0 的下载总量比原包小 **14.95%**，比直接 Zstd 再小 **8.52%**。真机冷读时，相对直接 Zstd 的额外还原耗时中位数为 **0.24 秒**。

<!-- android-summary-end -->

[下载命令行工具](https://github.com/zzjzzj1/storepack-apk/releases/latest) · [分发收益估算](#分发收益估算) · [算法与文件格式](#算法与文件格式) · [真机基准](#真机基准) · [商店接入](#商店接入)

## 分发收益估算

<!-- android-benefits-start -->

**只算新增手机的首次安装。** 小米 2025 年全球智能手机出货量为 **1.652 亿台**。取这个出货规模，假设每台新机从应用商店下载 30 款应用，每款交付一个平均 100 MiB 的完整 APK，对应 **49.56 亿次下载**。出货量来自年报，安装次数、分发渠道和包大小是本模型的假设。[小米集团 2025 年报，第 12 页](https://ir.mi.com/system/files-encrypted/nasdaq_kms/assets/2026/04/28/5-29-08/Xiaomi%202025%20AR_EN.pdf#page=14)

按 20 款应用的实测总字节比例折算，100 MiB 原包经直接 Zstd 压缩后为 92.97 MiB，经 StorePack 压缩后为 85.05 MiB。两种 CDN 计费方式分别估算。[实测样本与方法](#真机基准)

| 现有分发方案 | 每次下载少传 | 每台新机少传 | 全年少传 | 按流量计费年省 | 按峰值带宽计费年省 |
| --- | ---: | ---: | ---: | ---: | ---: |
| 原始 APK 直发 | 14.95 MiB | 448.5 MiB | 69.00 PiB | **796 万元** | **691 万元** |
| 直接 Zstd 压缩 | 7.92 MiB | 237.6 MiB | 36.55 PiB | **422 万元** | **366 万元** |

**这是只计新增设备的保守估算。** 存量手机上的新装、重装、全量升级，以及差分升级回退到全量包，都会增加可节省的流量。覆盖这些场景后，商店的实际收益可以远高于表中数值。按流量计费时，在包大小、压缩比例和单价相同的条件下，完整 APK 下载量翻倍，节省的费用也翻倍。

流量按 0.11 元/GiB，1 PiB = 2³⁰ MiB。带宽按 0.48 元/(Mbps·天)、全年 365 天估算，假设节省的流量与商店计费高峰重合，峰值带宽降幅为平均降幅的 2 倍。商店可用自身渠道的完整 APK 下载量、包体分布和 CDN 合同单价替换这些假设。

**从下载到可安装。** 假设先下载、再还原，耗时等于下载大小除以有效下载速度，再加上端侧还原耗时。将各应用冷读还原的六轮中位数相加，按原包总大小折算到每 100 MiB，直接 Zstd 约需 0.149 秒，StorePack 约需 0.284 秒。原包直发可直接交给安装器。

| 有效下载速度 | StorePack 下载并还原 | 比原始 APK 直发缩短 | 比直接 Zstd 缩短 |
| --- | ---: | ---: | ---: |
| 5 MiB/s | 17.29 秒 | **2.71 秒** | **1.45 秒** |
| 10 MiB/s | 8.79 秒 | **1.21 秒** | **0.66 秒** |

表中时间为串行模型估算。边下载边还原时，网络与解码可以重叠，端到端收益取决于商店的下载和安装链路。

<!-- android-benefits-end -->

**广告获客与首次激活。** 缩短等待时间可能减少用户在首次打开前的流失。可将同一渠道开始下载的新安装用户随机分流，在相同的广告归因窗口比较「开始下载 → 首次打开」的转化率。举例而言，若每天有 100 万名广告用户开始下载，激活率从 20.0% 升至 20.1%（提升 0.1 个百分点），则每月可增加 **3 万次首次激活**（100 万 × 30 × 0.001）。若每次新增激活的净贡献为 10 元，对应 **30 万元/月**。实际估算时，激活率提升取商店 A/B 实测值，单次净贡献取商店自己的业务数据。

## 快速开始

按运行环境下载 v0.5.0。每份压缩包都包含自带 Zstd 的独立可执行文件 `storepack-apk`、README 和许可证。[版本说明与 SHA256SUMS](https://github.com/zzjzzj1/storepack-apk/releases/tag/v0.5.0)

| 运行环境 | v0.5.0 下载 |
| --- | --- |
| Linux，x86-64，静态链接 musl | [linux-x86_64.tar.gz](https://github.com/zzjzzj1/storepack-apk/releases/download/v0.5.0/storepack-apk-v0.5.0-linux-x86_64.tar.gz) |
| Linux，ARM64，静态链接 musl | [linux-arm64.tar.gz](https://github.com/zzjzzj1/storepack-apk/releases/download/v0.5.0/storepack-apk-v0.5.0-linux-arm64.tar.gz) |
| macOS 11 及以上，Apple 芯片和 Intel 通用 | [macos-universal.tar.gz](https://github.com/zzjzzj1/storepack-apk/releases/download/v0.5.0/storepack-apk-v0.5.0-macos-universal.tar.gz) |
| Android 7.0 及以上，arm64-v8a，16 KiB ELF 段对齐 | [android-arm64-v8a.tar.gz](https://github.com/zzjzzj1/storepack-apk/releases/download/v0.5.0/storepack-apk-v0.5.0-android-arm64-v8a.tar.gz) |

```sh
# 在 Linux x86-64 上解包。其他平台替换归档文件名即可。
mkdir -p storepack-cli
tar -xzf storepack-apk-v0.5.0-linux-x86_64.tar.gz -C storepack-cli

# 服务端将已经签名的完整 APK 转为分发文件
./storepack-cli/storepack-apk pack app.apk app.apkr --level 19 --threads 8

# 客户端还原，用同一输入核对每个输出字节
./storepack-cli/storepack-apk restore app.apkr restored.apk --threads 4 --buffer-mib 40
cmp app.apk restored.apk
```

### 在 Android 手机上运行

先在电脑上用本机版本打包生成 `app.apkr`，再将 Android 版可执行文件和分发文件传到手机。下面的 `restore` 在手机 CPU 上执行，`adb pull` 只在还原完成后取回结果。

```sh
mkdir -p android-cli
tar -xzf storepack-apk-v0.5.0-android-arm64-v8a.tar.gz -C android-cli
device_dir=$(adb shell 'mktemp -d /data/local/tmp/storepack.XXXXXX' | tr -d '\r')
adb push android-cli/storepack-apk app.apkr "$device_dir/"
adb shell "cd '$device_dir' && chmod 755 storepack-apk && ./storepack-apk restore app.apkr restored.apk --threads 4 --buffer-mib 40"
adb pull "$device_dir/restored.apk" from-phone.apk
cmp app.apk from-phone.apk
```

### 命令和资源参数

```text
storepack-apk pack    INPUT.apk  OUTPUT.apkr [--level N] [--threads N] [--chunk-stored true|false]
storepack-apk restore INPUT.apkr OUTPUT.apk  [--threads N] [--buffer-mib N] [--max-bytes N]
storepack-apk --version
storepack-apk --help
```

| 参数 | 命令 | 默认值 | 含义 |
| --- | --- | ---: | --- |
| `--level` | pack | 19 | 每个候选帧的 Zstd 压缩等级。服务端可以用更多 CPU 时间换取较小包体 |
| `--chunk-stored` | pack | true | 对大于 8 MiB 的 ZIP STORED 条目，按原字节顺序每 32 MiB 压成一个独立 Zstd 帧。设为 `false` 时，每个大条目使用一个连续帧 |
| `--threads` | pack / restore | 自动 / 4 | 省略或传 0 时，服务端由 Rayon 选择线程数，客户端使用 4 个工作线程。正整数显式指定线程数 |
| `--buffer-mib` | restore | 40 | v4/v5 每次还原中所有在途分包共享的 I/O 缓冲预算，单位 MiB。本地文件还原会按剩余预算和 Zstd 窗口限制并发 |
| `--max-bytes` | restore | 4294967296 | 本次可生成的 APK 最大字节数。已发布 CLI 均为 64 位，可按商店清单中的文件大小设置 |

两条命令都要求目标文件名尚未被占用。CLI 在目标目录创建临时输出，成功后发布为最终文件名，失败时回收临时输出。下载包发布文件的 SHA-256 见 Releases 的 `SHA256SUMS`。编解码流程自身使用格式检查和 Zstd 帧校验。

默认布局适合已经下载到本地、可并行还原的大型游戏资源。服务端也可以在 22 级采用整条目单帧。手机独立选择线程数，同一份分发包也支持单线程顺序输入和输出。

```sh
storepack-apk pack game.apk game-chunked.apkr --level 19 --chunk-stored true
storepack-apk pack game.apk game-single.apkr --level 22 --chunk-stored false
storepack-apk restore game-chunked.apkr restored.apk --threads 2 --buffer-mib 32
```

## 算法与文件格式

### 从已签名 APK 到分发文件

APK 内的 DEX、资源或原生库经常已经按 ZIP DEFLATE 压缩。通用压缩器直接读取这些字节时，同一类信息散落在变长 Huffman 码和额外位中。StorePack 拆开这一层，把统计性质接近的字段集中起来交给 Zstd。客户端拿到原 Huffman 表和原 LZ77 决策，能够重写签名时的比特流。

```mermaid
flowchart LR
    A["已签名 APK"] --> Z["读取 ZIP / ZIP64 目录"]
    Z --> H["可处理的 DEFLATE 条目"]
    Z --> S["大于 8 MiB 的 STORED 条目"]
    S --> F["整条目单帧或 32 MiB 独立帧"]
    Z --> R["其余原始字节"]
    H --> T["解读 Huffman 符号<br/>保留 LZ77 长度与距离"]
    T --> C["分列并试压候选表示"]
    R --> C
    C --> P["按实际帧大小选布局与分包"]
    P --> W["v4 / v5 分发文件"]
    F --> W
    W --> D["客户端并行解帧和重放"]
    D --> O["写回原始签名 APK"]
```

服务端通过中央目录定位单卷 ZIP/ZIP64 中未加密、方法为 8 的条目。对可解析的 DEFLATE 流处理 stored、fixed Huffman 和 dynamic Huffman 三种块。ZIP 头、中央目录、签名块、对齐间隙、其他方法的数据以及无法解析的条目按原字节保留。跨块匹配只需要记下原长度和距离，整个过程都无需展开匹配引用的数据，也无需重新搜索 LZ77 匹配。[ZIP 解析](src/zip.rs) · [DEFLATE 实现](src/deflate.rs) · [RFC 1951](https://www.rfc-editor.org/rfc/rfc1951.html)

### 一次匹配如何变成几列

下面用两个块作例子。`M(3,4)` 表示原压缩器决定「向前引用 4 字节，匹配长 3 字节」。解读符号时只推进未压缩位置计数器 `p`。同一块的末尾另外记录匹配次数和尾部字面量数。

```text
块 H1    'c' 'a' 't' 'A' M(3,4)  'B' M(3,4)  结束
块 H2    'C' M(3,4)  'D' M(3,4)               结束

逻辑列                      内容
块信息                      H1(2 次匹配，尾部 0)，H2(2 次匹配，尾部 0)
每次匹配前的字面量数          4  1  1  1
匹配长度                    3  3  3  3
匹配距离                    4  4  4  4
字面量                      c  a  t  A  B  C  D
字面量所在的未压缩位置        0  1  2  3  7 11 15
```

实现里的分列帧有七列。除示例里的五类数据，还有用于编排输出区间的记录列和原样字节列。长度以 `length − 3` 表示，距离以 `distance − 1` 表示。若长度 258 原来使用符号 284 或 285，额外保留原写法。动态树同时保存生成码长表时采用的重复指令。即使两组编码能解出相同明文，这些位也会影响 APK 签名覆盖的原始字节。[字段读取与写回](src/format.rs) · [Huffman 码表](src/huffman.rs)

### 三种可选的重排和紧凑编码

**字面量按位置分列。** 服务端在每个分包里尝试 `N = 1、2、4、8`。遍历符号时，读到字面量就把它放进 `p mod N` 列，读到匹配就把 `p` 增加匹配长度。同一列内部保持原顺序。接着上面的例子，N 为 4 时得到以下布局。

```text
字面量           c  a  t  A  B   C   D
未压缩位置       0  1  2  3  7  11  15
位置 mod 4       0  1  2  3  3   3   3

列 0  [c]       列 1  [a]       列 2  [t]       列 3  [A B C D]
```

客户端从相同的长度和字面量个数推导 `p`，据此取回原字面量。文件里只需保存各列长度，启用分列的续片再记录起始位置的低三位。DEFLATE stored 块的原始负载保持连续，放在字面量区域的尾部。对有固定宽度记录或对齐字段的数据，相同位置的字节聚集后，Zstd 更容易找到可重复的片段。若原顺序压得更小，服务端保留原顺序。[字面量分列与逆变换](src/tokens.rs)

**连续字面量数、长度和距离。** 服务端对每个分包比较独立字段、4+4 位和 3+5 位三种连续数/长度表示。常见短值可共用一个字节，达到掩码上限的值把余量写入旁列。距离则比较变长整数、标签加低字节和包内 128 个常用距离的索引表，选表时把表自身的成本也计入帧长。

```text
示例第一对       run = 4, match_length = 3, len_code = 3 − 3 = 0
3+5 位表示      [ run: 100 ][ len_code: 00000 ] = 0x80
后三对           run = 1, len_code = 0         → 0x20 0x20 0x20
距离独立表示     distance − 1                  → 3 3 3 3
```

**纯复制区间的字节重排。** 服务端可以把偶数/奇数位置分开、按 4 字节步长分列，或把每个 4 KiB 页的前 16/64 字节集中起来。较大区间先用页对齐样本筛选，再比较完整帧的实际大小。原字节直接压成 Zstd 帧也是候选。这里的择小保证只针对同一分包中的已试候选，整 APK 的结果还受分包边界和头部开销影响。[候选生成](src/packet_encode.rs) · [逆排列](src/packet.rs)

```text
步长 2      a0 b0 a1 b1 a2 b2       →  a0 a1 a2 | b0 b1 b2
页头集中    H0·body0 H1·body1 …      →  H0 H1 … | body0 body1 …
```

### 实测选包与线上格式

服务端先以约 2 MiB 的原 APK 字节划分候选区间，大 DEFLATE 条目在完整块边界处分片，过大的单块可以转为分段原字节。单区间最多比较 `4 × 3 × 3 = 36` 种分列组合及原字节模式。随后试压相邻区间的合并方案，在已测单包与双包之间用动态规划选择总下载字节数最小的路径。首包单独保留，客户端可尽早输出。算法的最优性限于实际测过的路径。[分片与候选路径选择](src/packet_encode.rs)

```text
cost[0] = 0
cost[i] = min(cost[i−1] + 13 + frame_bytes(single[i]),
              cost[i−2] + 13 + frame_bytes(pair[i−1, i]))
此处为常规分包。第二项只用于允许合并且已经试压的相邻区间。
大 STORED 帧单独计入总大小，每帧另有 17 字节头。
```

```text
全局头       "APKRPL04" 或 "APKRPL05" (8 B) | 原 APK 长度 (u64 LE)
常规分包     mode:u8 | APK 输出长度:u32 | 解帧长度:u32 | 帧长:u32 | Zstd 帧
大 STORED    68:u8   | APK 输出长度:u64 | 帧长:u64 | Zstd 帧（v5）
…
分列帧解开   前六列长度 (6 × u32 LE)
             | 记录 | 原样字节 | 块头 | 连续数/标签 | 长度/旁列 | 距离 | 字面量
```

所有多字节整数采用小端。每包一个带内容长度和校验和的 Zstd 帧。模式 0 表示原字节，64–67 表示四种纯字节重排，分列模式按 `1 + distance_mode + 4 × sequence_mode + 16 × literal_bits` 编号。这些常规包最多还原 8 MiB APK，解帧后的列数据最多 16 MiB。模式 68 只携带一个大 STORED 条目或其连续切片，输出和压缩长度均为 64 位。只有出现模式 68 才写 v5，其余 APK 继续写 v4。0.5.0 客户端支持 v1–v5，商店向支持 v5 的客户端分发新格式。旧全局单帧格式在流式读取时可能暂存列数据。[分包格式](src/packet.rs) · [STORED 解帧](src/stored.rs) · [兼容解码](src/global.rs)

### 客户端如何并行和流式还原

顺序流接口同步处理首包并立即写出。后续常规分包由工作线程并行解码，调用线程按 APK 字节顺序写出。任一分包解完即可归还临时缓冲预算，排队的结果只按输出字节数占用预算，直到写入完成。预算和在途名额足够时就可以继续读入下一包。遇到大 STORED 帧时先提交在途输出，再用两个 128 KiB 缓冲区逐块读写。边下载边还原、直接写入安装会话均可使用这条路径。[顺序流调度](src/packet.rs) · [抖音顺序流真机实测](benchmarks/android/frame-scheduling.md#抖音顺序流的分阶段记账)

```mermaid
sequenceDiagram
    participant IO as 调用线程
    participant A as 工作线程 A
    participant B as 工作线程 B
    participant Out as 输出端
    IO->>Out: 同步还原并写出包 0
    IO->>A: 包 1
    IO->>B: 包 2
    B-->>IO: 包 2 已解完，归还临时缓冲预算
    IO->>B: 若预算足够，提交包 3
    A-->>IO: 包 1 已完成
    IO->>Out: 写包 1，释放输出预算
    IO->>Out: 写包 2，释放输出预算
```

在 Android、Linux 和 macOS 上，CLI 对落盘的 v5 下载包使用本地文件接口。调度器顺序读取帧头，各工作线程直接读写各自的 APK 区间，因此帧可以乱序完成。任一帧写完就归还它预留的内存，只要预算和任务名额足够，就立即提交下一帧。`--threads` 控制工作线程数，已提交且尚未完成的帧数最多为 `min(2 × 工作线程数, 16)`。[本地文件调度](src/file_restore.rs)

例如，在 32 MiB 预算下，帧 A 预留 20 MiB，帧 B 预留 10 MiB。B 先写完，可用预算从 2 MiB 回到 12 MiB。这时需要 8 MiB 的帧 C 就能开始，A 可以继续解码。

大 STORED 帧的内存预留包括 Zstd 窗口和 I/O 缓冲。当这两项之和超过共享预算时，该帧独占预算。22 级整条目单帧的窗口可达 **128 MiB**，进程峰值 RSS 可能超过默认的 40 MiB 分包预算。

例如，8 MiB 窗口的大 STORED 帧为并行调度预留 8.25 MiB。四个这样的帧同时运行需要至少 33 MiB 共享预算，并且 `--threads` 至少为 4。32 MiB 窗口的两个帧并行需要 64.5 MiB，CLI 可传 `--buffer-mib 65`。

```text
原字节包预留   = 压缩帧长 + APK 输出长
重排包预留     = 解帧长度 + max(压缩帧长, APK 输出长)
在途分包数    ≤ min(2 × 工作线程数, 16)
在途预留之和  ≤ 本次还原的共享预算
```

默认 40 MiB 是分包缓冲预算，进程 RSS 还包括线程栈、分配器和 Zstd 上下文。常规分包在解帧后释放压缩输入，再分配重放输出。较大缓冲使用匿名映射，用完后归还操作系统。v4/v5 还原的辅助临时文件为 **0 字节**，写入磁盘时须为最终 APK 预留空间。短读、短写和输出背压由流接口处理。[缓冲分配和有序提交](src/packet.rs)

## 真机基准

21 份已签名的 base APK，统一采用 Zstd 1.5.7、等级 19。下表比较直接 Zstd、微软 preflate-rs 和 StorePack 0.5.0 默认顺序流。中国版亚马逊单列展示，商店体积收益和 CDN 估算沿用其余 20 款应用。详细记录同时列出 StorePack 0.4.0 和各方案的资源占用。[逐应用对照](benchmarks/android/three-way.md)

<!-- android-benchmark-start -->

20 款应用各下载一次，原始 APK 合计 **3,777.17 MiB**，直接 Zstd 为 **3,511.60 MiB**，StorePack 0.5.0 为 **3,212.49 MiB**。相对原包节省 **14.95%**，相对直接 Zstd 再省 **299.10 MiB（8.52%）**。先计算同一应用、同一轮相对 Zstd 的额外耗时，再按应用取中位数，冷读为 **242 ms**，热读为 **287 ms**。

微软 preflate-rs 0.8.0 + Zstd 19 在 16/21 款上完成逐字节还原。其冷读耗时为单次测量，直接 Zstd 和 StorePack 取原六轮中位数。剔除中国版亚马逊后，在三种方案均成功的 15 款上，相对直接 Zstd，preflate-rs 合计节省 **3.94%**，StorePack 节省 **8.61%**。

| 应用 | 版本 | 原包 MiB | Zstd MiB | StorePack 0.5.0 MiB | StorePack 较 Zstd 节省 | preflate-rs MiB | 冷读 Zstd ms | 冷读 StorePack ms | 冷读 preflate-rs ms（单次） |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| WPS Office | 26.11.2 | 169.55 | 154.56 | 139.40 | 9.81% | 140.57 | 269 | 427 | 10003 |
| 唯品会 | 9.89.7 | 99.52 | 90.38 | 79.78 | 11.73% | 73.98 | 169 | 232 | 10624 |
| 钉钉 | 9.0.10 | 365.89 | 321.48 | 303.99 | 5.44% | 318.68 | 554 | 841 | 2175 |
| 百度地图 | 22.3.0 | 218.24 | 204.50 | 187.51 | 8.31% | 编码失败 | 321 | 485 | — |
| 番茄小说 | 7.4.7.32 | 146.41 | 136.25 | 124.11 | 8.91% | 133.90 | 224 | 402 | 1219 |
| 支付宝 | 12.12.62.8000 | 178.10 | 176.01 | 163.16 | 7.30% | 175.61 | 281 | 537 | 1340 |
| 京东 | 16.2.50 | 76.49 | 72.27 | 67.41 | 6.73% | 71.81 | 117 | 237 | 831 |
| 网易云音乐 | 9.6.40 | 160.51 | 149.68 | 137.18 | 8.35% | 编码失败 | 229 | 488 | — |
| 美团外卖 | 8.87.2 | 61.64 | 58.86 | 52.91 | 10.11% | 48.57 | 107 | 186 | 5576 |
| 美团 | 12.71.202 | 84.43 | 77.72 | 71.20 | 8.39% | 76.43 | 137 | 297 | 743 |
| 微博 | 16.12.1 | 181.01 | 165.84 | 153.24 | 7.60% | 编码失败 | 276 | 543 | — |
| 快手 | 14.11.10.51626 | 182.33 | 174.96 | 160.74 | 8.13% | 172.86 | 263 | 575 | 1673 |
| 今日头条 | 19.5.0 | 203.39 | 183.92 | 167.01 | 9.19% | 183.59 | 298 | 661 | 1058 |
| 抖音 | 41.5.0 | 338.92 | 318.23 | 293.04 | 7.92% | 317.88 | 449 | 1076 | 1617 |
| 淘宝 | 10.69.0 | 73.72 | 69.50 | 63.19 | 9.07% | 68.72 | 128 | 244 | 617 |
| 微信 | 8.0.80 | 273.06 | 262.38 | 236.49 | 9.87% | 编码失败 | 367 | 793 | — |
| QQ | 9.3.90 | 384.05 | 362.69 | 335.40 | 7.53% | 编码失败 | 512 | 1055 | — |
| QQ 浏览器 | 20.8.7.7039 | 168.27 | 155.58 | 141.67 | 8.94% | 154.29 | 258 | 485 | 2046 |
| 喜马拉雅 | 9.5.37.3 | 168.49 | 158.21 | 141.85 | 10.34% | 153.69 | 274 | 449 | 3078 |
| 哔哩哔哩 | 9.22.0 | 243.17 | 218.59 | 193.23 | 11.60% | 182.66 | 406 | 719 | 18026 |
| 亚马逊购物（中国版） | 31.25.1.600 | 35.90 | 23.42 | 22.76 | 2.80% | 21.42 | 89 | 82 | 1253 |

**21 款真机样本的资源占用。** 直接 Zstd 和 StorePack 的典型值先取每款六轮中位数，再跨应用取中位数。preflate-rs 的典型值取各款单次冷读峰值的中位数。单轮最高值取各方案已采集的最大值。

| 输入缓存 | 解码器 | 典型峰值 CPU | 单轮最高 CPU | 典型峰值 RSS | 单轮最高 RSS |
| --- | --- | ---: | ---: | ---: | ---: |
| 冷读 | 直接 Zstd | 100.0% | 100.0% | 10.66 MiB | 11.04 MiB |
| 冷读 | StorePack 0.5.0 | 483.0% | 498.1% | 35.16 MiB | 40.35 MiB |
| 冷读（单次） | preflate-rs | 100.0% | 321.7% | 268.92 MiB | 335.68 MiB |
| 热读 | 直接 Zstd | 100.0% | 100.0% | 10.78 MiB | 11.12 MiB |
| 热读 | StorePack 0.5.0 | 477.9% | 497.1% | 35.66 MiB | 41.90 MiB |

preflate-rs 的 RSS 统计覆盖 16 款成功还原的应用，CPU 统计覆盖其中有调度记录的 14 款。

<!-- android-benchmark-end -->

测试在同一台 REDMI K80 Ultra（Android 17、ARM64）上进行。直接 Zstd 和两版 StorePack 在冷、热读下各跑六轮，轮换执行顺序。preflate-rs 单独取一次冷读。冷读实测输入页驻留率为 0%，热读为 100%。计时从打开文件至完成顺序写入，同步刷盘另计。峰值 RSS 取进程内存高水位，峰值 CPU 取所有线程在任意连续 20 ms 内的最高调度占用，100% 对应一个逻辑核。每个入表耗时均对应一次与原 APK 逐字节一致的还原。[测量方法与逐轮记录](benchmarks/android/README.md)

独立的容量测试用重复的 16 KiB 数据块生成一个 2 GiB 的 ZIP STORED 条目。两种布局都在 Mac 和 Android 上验证了完整还原，覆盖普通文件与顺序输入。该样本用于检验大文件偏移、流式输出和窗口内存，单独报告。[2 GiB 分块与单帧实测](benchmarks/android/stored-regression.md#2-gib-单条目压力测试)

### 哪些变换贡献了体积收益

抖音 41.5.0，StorePack 0.4.0 的 v4 布局，Zstd 19。所有组均保留 Huffman 字段分列、字面量按原始偏移择优和原字节压缩候选。每组均重新选择包边界，表中是完整分发文件大小。

| 连续数与长度紧凑编码 | 距离紧凑编码 | 关闭纯复制区间重排 | 开启纯复制区间重排 |
| --- | --- | ---: | ---: |
| 关 | 关 | 306.115 MiB | 306.040 MiB |
| 开 | 关 | 301.065 MiB | 300.989 MiB |
| 关 | 开 | 298.239 MiB | 298.164 MiB |
| 开 | 开 | 293.082 MiB | 293.006 MiB |

单独检验字面量布局时，其余优化均开启。抖音按原顺序保存字面量得到 296.770 MiB，按字面量序号分列得到 296.723 MiB，按原始未压缩位置择优得到 293.006 MiB。匹配长度造成的位置跳跃会改变字面量所属的列，这正是两种分列实验的区别。[消融实验字节数](benchmarks/ablation.json)

## 商店接入

服务端在 APK 完成签名后生成 `.apkr` 并发布到 CDN。客户端根据分发元数据选择兼容解码器，以预期 APK 大小设置输出上限，将输出交给暂存文件或安装会话。成功返回后再提交安装，由 Android 或商店原有流程验证 APK 签名。Zstd 帧校验用于检测传输损坏。应用商店接入、性能评估及集成支持可联系项目维护者，**微信 `zzj20010412zzh`**。[Android APK 签名说明](https://source.android.com/docs/security/features/apksigning/v2)

### Rust

```toml
[dependencies]
# 使用本版本源码，路径按应用项目的位置设置
apk_replay = { package = "storepack-apk", path = "../storepack-apk" }
```

```rust
use apk_replay::Codec;
use std::io::{self, Read, Write};

fn restore_from_download(
    codec: &Codec, download: impl Read, install: impl Write, expected_bytes: usize,
) -> io::Result<usize> {
    let written = codec.restore_stream(download, install, expected_bytes)?;
    if written != expected_bytes {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "APK size mismatch"));
    }
    Ok(written)
}

// 为多次下载复用同一线程池
fn download_codec() -> io::Result<Codec> {
    Codec::new(0)
}
```

`Codec::pack` 使用默认分帧策略。服务端用 `Codec::for_packing(0)` 自动选择编码线程数，可显式传入 `PackOptions`。手机客户端可根据输入来源选择顺序流或本地文件接口。全量内存接口 `restore` 和 `restore_into` 适合调用方已经持有完整缓冲区的情况。[Rust 公共接口](src/lib.rs)

```rust
use apk_replay::{Codec, PackOptions};
use std::{fs::File, io};

fn pack_for_size(codec: &Codec, apk: &[u8]) -> io::Result<Vec<u8>> {
    let options = PackOptions { level: 22, chunk_stored: false };
    let (wire, _) = codec.pack_with_options(apk, options)?;
    Ok(wire)
}

#[cfg(unix)]
fn restore_local(codec: &Codec, download: &File, empty_output: &File, limit: usize)
    -> io::Result<usize> {
    codec.restore_file(download, empty_output, limit)
}
```

### C / JNI

```c
#include "apk_replay.h"

int restore_download(apk_replay_read_fn read_fn, void *source,
                     apk_replay_write_fn write_fn, void *sink,
                     uint64_t apk_limit, uint64_t *written) {
    return apk_replay_restore_stream(read_fn, source, write_fn, sink,
                                     apk_limit, 0, 0, written);
}

// 已下载到磁盘，两端为可定位的普通文件，输出文件为空且可写
int restore_local(int input_fd, int output_fd, uint64_t apk_limit, uint64_t *written) {
    return apk_replay_restore_fds(input_fd, output_fd, apk_limit, 0, 0, written);
}
```

读写回调都在调用线程执行。读回调返回 0 表示 EOF，负值表示 I/O 失败。返回状态为 0 时 `written` 才有效，流中途失败时应丢弃已写前缀。共享库沿用 `libapk_replay` 和 `apk_replay_*` ABI，Android 可通过 NDK/JNI 桥接。release 归档分发 CLI，共享库可从同一标签构建。[C 头文件](include/apk_replay.h) · [完整的 C 流式调用示例](examples/stream_benchmark.c)

## 从源码构建

```sh
git clone https://github.com/zzjzzj1/storepack-apk.git
cd storepack-apk
cargo test --release --locked
cargo build --release --locked --bin storepack-apk --lib
python3 scripts/smoke.py --binary target/release/storepack-apk
```

编译需要 Rust 工具链和目标平台的 C 编译器。发布配置锁定 Rust 版本和 Cargo 依赖，并通过 `zstd-sys` 编译上游 Zstd C 源码。Linux 发行包静态链接 musl，macOS 使用通用二进制，Android 使用 NDK 与系统 Bionic。下面以 Linux 主机交叉构建 Android CLI 和共享库为例。

```sh
rustup target add aarch64-linux-android
ndk_bin="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/linux-x86_64/bin"
export CC_aarch64_linux_android="$ndk_bin/aarch64-linux-android24-clang"
export AR_aarch64_linux_android="$ndk_bin/llvm-ar"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$CC_aarch64_linux_android"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS="-C link-arg=-Wl,-z,max-page-size=16384"
cargo build --release --locked --target aarch64-linux-android --bin storepack-apk --lib
```

使用 MIT 许可证，允许商用。第三方组件遵循各自许可证，二进制发行包附带相应声明。[MIT 许可证](LICENSE) · [第三方声明](THIRD-PARTY.md) · [三端发布流程](.github/workflows/release.yml)
