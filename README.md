# StorePack APK

<!-- android-summary-start -->

StorePack APK 是面向 Android 应用商店全量分发的无损压缩库。服务端利用 APK 中已有的 DEFLATE 结构缩小下载包。客户端支持**边下载边还原、多线程解码和顺序流式写入**，可直接写入文件或 Android 安装会话。还原的 APK 与原签名文件逐字节一致。

在抖音、微信、支付宝、淘宝等 **100 款主流 Android 应用**上，StorePack 的下载总量比直接 Zstd 19 少 **8.55%**。按[双机流式基准](#真机基准)折算，每冷读还原 100 MiB 原包，REDMI K80 Ultra（高端机样本）多用 **112 ms**，一加 6T（低端机样本）多用 **239 ms**。

<!-- android-summary-end -->

[Android SDK](android/README.md) · [Demo](android/demo/) · [命令行工具](#快速开始) · [分发收益估算](#分发收益估算) · [真机基准](#真机基准) · [算法与文件格式](#算法与文件格式) · [验证用例](#验证用例) · [商店接入](#商店接入) · [下载版本](https://github.com/zzjzzj1/storepack-apk/releases/latest)

## 分发收益估算

<!-- android-benefits-start -->

**已使用 Zstd 的商店**每分发 100 MiB 原包，下载量从 93.41 MiB 降至 85.42 MiB，少传 **7.99 MiB**。

[小米 2025 年报](https://ir.mi.com/system/files-encrypted/nasdaq_kms/assets/2026/04/28/5-29-08/Xiaomi%202025%20AR_EN.pdf#page=14)披露全球智能手机出货量为 1.652 亿台。以此为规模参考，假设每台新机安装 30 款应用，平均原包为 100 MiB，全年共 49.56 亿次全量下载。按样本的总节省率估算，每台新机少传 239.7 MiB，全年少传 **36.88 PiB**。只计新增设备，未计存量设备的新装、重装和升级。

| CDN 计费方式 | 假设 | 年节省估算 |
| --- | --- | ---: |
| 按流量 | 0.11 元/GiB | **425 万元** |
| 按峰值带宽 | 0.48 元/(Mbps·天)，峰值降幅为平均降幅的 2 倍 | **369 万元** |

两种计费方式独立估算，不能相加。实际收益取决于应用构成、商店覆盖率和计费合同。

### 下载与还原用时

以 100 MiB 原包为例，按固定网速先下载再还原，取各设备冷读实测值。估算不含系统安装和首次启动。边下载边还原时，网络传输与解码可以重叠。

| 设备 | 网速 | 直接 Zstd 19 | StorePack | 净省时间 | 缩短比例 |
| --- | ---: | ---: | ---: | ---: | ---: |
| REDMI K80 Ultra | 5 MiB/s | 18.83 秒 | 17.35 秒 | **1.49 秒** | **7.89%** |
| REDMI K80 Ultra | 10 MiB/s | 9.49 秒 | 8.80 秒 | **0.69 秒** | **7.24%** |
| 一加 6T | 5 MiB/s | 19.06 秒 | 17.70 秒 | **1.36 秒** | **7.13%** |
| 一加 6T | 10 MiB/s | 9.72 秒 | 9.16 秒 | **0.56 秒** | **5.76%** |

<!-- android-benefits-end -->

**首次激活。** 若每天有 100 万名广告用户开始下载，下载到首次打开的转化率提高 0.1 个百分点，每月可增加 3 万次激活。按每次净贡献 10 元估算，约为 30 万元/月。转化率提升需用商店 A/B 测试验证。

## 真机基准

<!-- android-benchmark-start -->

我们在**一台高端机和一台低端机**上完成了同一批 100 款应用的交错测试。每款下载一次，直接 Zstd 共 14.756 GiB，StorePack 共 13.494 GiB，少传 **1,292.55 MiB**。StorePack 在 100 款应用上缩小了下载包，单款节省率中位数为 **8.41%**。

| 设备档位 | 机型 | 处理器 | 系统 | 逐应用结果 |
| --- | --- | --- | --- | --- |
| 高端机 | REDMI K80 Ultra | MT6991 | Android 17 | [100 款明细](benchmarks/android/redmi.md) |
| 低端机 | 一加 6T | 骁龙 845 | Android 10 | [100 款明细](benchmarks/android/oneplus.md) |

档位按本次设备的实测处理能力划分。一加 6T 作为低端性能样本，结果仅代表这两台设备。

### 流式还原耗时

耗时和内存来自 2026-12-14 的原生流式接口基准，供接入评估参考。本次发布未重新计时全部应用。测试程序和解码库的摘要见 [run.json](benchmarks/android/run.json)。

单位为 ms，按每 100 MiB 原 APK 折算。先取每款应用 6 次正式测量的中位数，再将耗时相加并按原包总量换算。

| 设备 | 缓存 | 直接 Zstd 19 | StorePack | 额外耗时 |
| --- | --- | ---: | ---: | ---: |
| REDMI K80 Ultra | 冷读 | 149.48 | 261.35 | +111.86 |
| REDMI K80 Ultra | 热读 | 106.43 | 244.62 | +138.19 |
| 一加 6T | 冷读 | 379.36 | 618.34 | +238.97 |
| 一加 6T | 热读 | 220.88 | 474.64 | +253.76 |

### 进程峰值 RSS

单位为 MiB。典型值先取每款应用 6 次进程峰值的中位数，再取所有应用的中位数。最高值取全部正式测量中的最大值。

| 设备 | 缓存 | Zstd 典型值 | StorePack 典型值 | Zstd 最高值 | StorePack 最高值 |
| --- | --- | ---: | ---: | ---: | ---: |
| REDMI K80 Ultra | 冷读 | 10.68 | 35.49 | 11.05 | 41.29 |
| REDMI K80 Ultra | 热读 | 10.79 | 36.09 | 11.08 | 41.04 |
| 一加 6T | 冷读 | 11.16 | 27.99 | 11.35 | 36.37 |
| 一加 6T | 热读 | 11.16 | 28.61 | 11.32 | 37.04 |

直接 Zstd 使用单帧单线程解码。StorePack 使用 4 个工作线程和 40 MiB 在途缓冲预算。两种方案在手机本地交错运行，从打开文件计时到按顺序写完最后一个 APK 字节。不含网络、缓存准备、强制刷盘、校验及安装。差值均用未取整数据计算。两台设备共计 **4,800 次正式计时**，加上预热共 **5,600 次还原**，输出均与原签名 APK 逐字节一致。

<!-- android-benchmark-end -->

[逐应用下载量](benchmarks/android/sizes.md) · [双机测量方法](benchmarks/android/README.md) · [汇总 CSV](benchmarks/android/results.csv) · [逐轮数据 CSV](benchmarks/android/trials.csv)

## 快速开始

**Android 客户端**引入 [StorePack Android 0.7.1 AAR](https://github.com/zzjzzj1/storepack-apk/releases/download/v0.7.1/storepack-android-0.7.1.aar)。安装器接收 APK 文件时用 `restoreFile`，直接写入安装会话时用 `restore`。[两个接口的用法](#商店接入) · [对比测试 Demo](android/demo/)

**服务端**使用与 SDK 配套的 [0.7.1 CLI](https://github.com/zzjzzj1/storepack-apk/releases/tag/v0.7.1)，生成以 `ZZJZZH01` 开头的 `.apkr`。在仓库根目录执行以下命令即可从源码构建，并用一个签名 APK 验证打包和还原。

```sh
cargo build --release --locked --bin storepack-apk
tool=./target/release/storepack-apk
"$tool" --version
"$tool" pack app.apk app.apkr --level 19 --threads 8
"$tool" restore app.apkr restored.apk --threads 4 --buffer-mib 40
cmp app.apk restored.apk
```

[发布页](https://github.com/zzjzzj1/storepack-apk/releases)提供各平台的独立 CLI 和 `SHA256SUMS`。解包后可直接运行 `./storepack-apk --help`，无需另装 Zstd。使用前请核对 CLI 版本和 SDK 版本。

| 运行环境 | 归档文件名后缀 |
| --- | --- |
| Linux，x86-64，静态链接 musl | `linux-x86_64.tar.gz` |
| Linux，ARM64，静态链接 musl | `linux-arm64.tar.gz` |
| macOS 11 及以上，Apple 芯片和 Intel 通用 | `macos-universal.tar.gz` |
| Android 7.0 及以上，arm64-v8a，16 KiB ELF 段对齐 | `android-arm64-v8a.tar.gz` |

### 在手机上验证 CLI 输出

准备好 `app.apkr` 和 Android 版 CLI。以下命令在手机上完成还原，并把结果取回电脑比对。

```sh
mkdir -p android-cli
# 当前目录放一份 Android 归档
tar -xzf storepack-apk-v*-android-arm64-v8a.tar.gz -C android-cli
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
| `--level` | pack | 19 | 每个候选帧的 Zstd 压缩等级。较高级别通常需要更长的打包时间 |
| `--chunk-stored` | pack | true | 对大于 8 MiB 的 ZIP STORED 条目，按原字节顺序每 32 MiB 压成一个独立 Zstd 帧。设为 `false` 时，每个大条目使用一个连续帧 |
| `--threads` | pack / restore | 自动 / 4 | 省略或传 0 时，服务端由 Rayon 选择线程数，客户端使用 4 个工作线程。正整数显式指定线程数 |
| `--buffer-mib` | restore | 40 | 每次还原的在途分包共享预算，最低 25 MiB。调度器根据剩余预算限制并发 |
| `--max-bytes` | restore | 4294967296 | 本次可生成的 APK 最大字节数。已发布 CLI 均为 64 位，可按商店清单中的文件大小设置 |

CLI 只创建新文件，成功后才将临时输出改为目标文件名。打包时的分帧方式与客户端线程数可独立配置。

```sh
storepack-apk pack game.apk game-chunked.apkr --level 19 --chunk-stored true
storepack-apk pack game.apk game-single.apkr --level 22 --chunk-stored false
storepack-apk restore game-chunked.apkr restored.apk --threads 2 --buffer-mib 32
```

## 算法与文件格式

### 从已签名 APK 到分发文件

APK 内的 DEX、资源或原生库经常已经按 ZIP DEFLATE 压缩。通用压缩器直接读取这些字节时，同一类信息散落在变长 Huffman 码和额外位中。StorePack 拆开这一层，把统计性质接近的字段集中起来交给 Zstd。客户端拿到原 Huffman 表和原 LZ77 决策，能够重写签名时的比特流。

```mermaid
flowchart TB
    A["已签名 APK"] --> Z["读取 ZIP / ZIP64 目录"]
    Z --> D["可解析的 DEFLATE 条目"]
    Z --> R["其余字节<br/>含小型 STORED 条目"]
    Z --> S["单个 STORED 条目<br/>大于 8 MiB"]
    D --> H["解码 Huffman，保留 LZ77 指令<br/>按列组织字面量、长度和距离"]
    H --> C["用 Zstd 试压候选布局<br/>选择分包边界"]
    R --> C
    S --> T["保持字节顺序，直接用 Zstd 压缩<br/>每 32 MiB 一帧或整个条目一帧"]
    C --> P["普通分包 · 13 字节帧头"]
    T --> B["大 STORED 分包 · 17 字节帧头"]
    P --> W["同一份 APKR · ZZJZZH01<br/>按原 APK 区间顺序写入分包"]
    B --> W
    W --> F["restoreFile · 本地文件<br/>按偏移并行读写"]
    W --> I["restore · 输入流到输出流<br/>并行解码，按序写出"]
    F --> O["逐字节还原原始签名 APK"]
    I --> O
    classDef wire fill:#e0f2fe,stroke:#0369a1,color:#082f49,stroke-width:2px
    class W wire
```

服务端通过中央目录定位单卷 ZIP/ZIP64 中未加密、方法为 8 的条目。对可解析的 DEFLATE 流处理 stored、fixed Huffman 和 dynamic Huffman 三种块。ZIP 头、中央目录、签名块、对齐间隙、其他方法的数据以及无法解析的条目按原字节保留。跨块匹配只需要记下原长度和距离，整个过程都无需展开匹配引用的数据，也无需重新搜索 LZ77 匹配。[ZIP 解析](src/zip.rs) · [DEFLATE 实现](src/deflate.rs) · [RFC 1951](https://www.rfc-editor.org/rfc/rfc1951.html)

### 一次匹配如何变成几列

`M(3,4)` 表示从当前位置向前 4 字节处引用 3 字节。服务端只记录匹配指令并推进未压缩位置 `p`。每个块另记匹配次数和尾部字面量数。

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

**字面量按位置分列。** 服务端在每个分包里尝试 `N = 1、2、4、8`。读到字面量就把它放进 `p mod N` 列，再将 `p` 加 1。读到匹配就将 `p` 加上匹配长度。列内保持原顺序。上例中取 `N = 4`，得到以下布局。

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

**纯复制区间的字节重排。** 服务端可以把偶数/奇数位置分开、按 4 字节步长分列，或把每个 4 KiB 页的前 16/64 字节集中起来。较大区间先用页对齐样本筛选，再比较完整帧的实际大小。[候选生成](src/packet_encode.rs) · [逆排列](src/packet.rs)

```text
步长 2      a0 b0 a1 b1 a2 b2       →  a0 a1 a2 | b0 b1 b2
页头集中    H0·body0 H1·body1 …      →  H0 H1 … | body0 body1 …
```

### 如何选择分包边界

服务端先以约 2 MiB 的原 APK 字节划分候选区间，大 DEFLATE 条目在完整块边界处分片，过大的单块可以转为分段原字节。

每个常规区间先按原字节顺序直接压成 Zstd 帧（模式 0）。含 DEFLATE 数据的区间最多试压 `4 × 3 × 3 = 36` 种分列组合。只有新帧更小时才替换当前帧。整包大小还受分包边界和帧头开销影响。

随后试压相邻区间的合并方案，在已测单包与双包之间用动态规划选择总下载字节数最小的路径。首包单独保留，客户端可尽早输出。算法的最优性限于实际测过的路径。[分片与候选路径选择](src/packet_encode.rs)

```text
cost[0] = 0
cost[i] = min(cost[i−1] + 13 + frame_bytes(single[i]),
              cost[i−2] + 13 + frame_bytes(pair[i−1, i]))
此处为常规分包。第二项只用于允许合并且已经试压的相邻区间。
大 STORED 帧单独计入总大小，每帧另有 17 字节头。
```

### APKR 文件结构

每份 `.apkr` 只有一个 16 字节的全局头。前 8 字节固定为 ASCII `ZZJZZH01`（十六进制 `5A 5A 4A 5A 5A 48 30 31`），接下来 8 字节记录原 APK 长度。客户端在写出数据前检查魔数和长度上限。全局头之后的分包按原 APK 的字节顺序排列。每个分包的首字节决定该分包的解析方式。

```text
全局头       "ZZJZZH01" (8 B ASCII) | 原 APK 长度 (u64 LE)
常规分包     mode:u8 | APK 输出长度:u32 | 解帧长度:u32 | 帧长:u32 | Zstd 帧
大 STORED    68:u8   | APK 输出长度:u64 | 帧长:u64 | Zstd 帧
…
分列帧解开   前六列长度 (6 × u32 LE)
             | 记录 | 原样字节 | 块头 | 连续数/标签 | 长度/旁列 | 距离 | 字面量
```

所有多字节整数采用小端。每包一个带内容长度和校验和的 Zstd 帧。模式 0 表示原字节，64–67 表示四种纯字节重排，分列模式按 `1 + distance_mode + 4 × sequence_mode + 16 × literal_bits` 编号。这些常规包最多还原 8 MiB APK，解帧后的列数据最多 16 MiB。模式 68 只携带一个大 STORED 条目或其连续切片，输出和压缩长度均为 64 位。[分包格式](src/packet.rs) · [STORED 解帧](src/stored.rs) · [帧解码](src/decode.rs)

### 客户端如何加速还原

以 `'B' M(3,4)` 为例，客户端把字面量 `B` 和随后的匹配合并写入。即使用最长的合法编码，所有字段也能放进一个 64 位整数。

```text
输出顺序    字面量 B | 长度码 | 长度附加位 | 距离码 | 距离附加位
最多占用       15   +   15   +      5     +   15   +     13   = 63 位

run = 0    只写匹配
run = 1    合写最后一个字面量和匹配
run = 2    直接写第一个字面量，再合写第二个和匹配
run > 2    批量写前 run−1 个字面量，再合写最后一个和匹配
```

例如 `A B C D E M(3,4)`，先独立拼出 `AB` 和 `CD`，合并为 `ABCD` 一次写入，再把 `E` 和匹配一起写入。四个字面量最多占 60 位。原序和分列布局都按这个顺序写回，不足四个的部分逐个处理。

- **少读旁列。** 连续数与长度都能装进标签时直接取值。使用分列距离时，一次读取 8 个标签，按最高位的前缀和定位各自的低字节。剩下不足 8 个的距离逐个读取。[字段还原](src/tokens.rs)
- **少算重复的编码。** 固定树复用长度表。动态树在块内匹配数达到 257 时预计算长度码和附加位，小块按需计算。长度 258 的两种写法仍分开处理。对已校验的距离，用前导零计数、移位和掩码计算距离符号和附加位，再从当前块的 Huffman 表取码字。[匹配回放](src/deflate.rs)
- **减少写位次数。** 合写时只提交完整字节。输出区间剩余空间足够时一次写 8 字节，未满一字节的位留在累加器中。到达片段尾部时只写有效字节。[位写入器](src/bytes.rs)

### 客户端如何并行和流式还原

同一份 `.apkr` 可以交给任一接口。输入和输出都是本地文件时，使用 `restoreFile`。从网络流读取或向安装会话写入时，使用 `restore`。包内是否包含大 STORED 条目不影响这个选择。

#### 本地文件还原

`restoreFile(source, target)` 从帧头读出压缩长度和输出长度。累加前者得到下一帧的输入位置，累加后者得到下一段 APK 的写入位置。工作线程可以独立读取、解码并写回互不重叠的区间。任一帧完成就释放其预留的预算。[本地文件调度](src/file_restore.rs)

```text
输入 APKR   [16 B 全局头][普通分包 A][大 STORED 分包 B][普通分包 C]
工作线程 A              读 A ─────────────── 写入区间 A
工作线程 B              读 B ── 写入区间 B ── 读 C ── 写入区间 C
输出 APK    [       区间 A       ][       区间 B       ][  区间 C  ]

下一帧输入偏移 = 当前帧输入偏移 + 帧头长度 + 压缩帧长度
下一帧输出偏移 = 当前帧输出偏移 + 当前帧的 APK 输出长度
```

即使 A 还在解码，B 也可以先写入最终位置。所有帧写完并校验通过后，SDK 才将输出发布到目标路径。

#### 顺序流式还原

AAR 的 `restore(input, output)` 同步还原首包，随后由工作线程并行解码普通分包，调用线程按 APK 顺序写出。每帧解完就释放临时缓冲，等待写出的帧只占用输出缓冲。只要预算和并发名额允许，就能继续读入下一帧。遇到大 STORED 帧时，先写完前面的分包，再用两个 128 KiB 缓冲区逐块读写这一帧。[顺序流调度](src/packet.rs)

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

#### 分包预算

```text
原字节包预留   = 压缩帧长 + APK 输出长
重排包预留     = 解帧长度 + max(压缩帧长, APK 输出长)
大 STORED 帧   = 文件接口按 256 KiB + Zstd 窗口预留，超过预算时独占执行
                 流式接口单独执行，使用 256 KiB 读写缓冲，另需 Zstd 窗口
在途分包数    ≤ min(2 × 工作线程数, 16)
在途预留之和  ≤ 本次还原的共享预算
```

**分包预算默认为 40 MiB，最低 25 MiB。** 普通分包最多需要 16 MiB 指令缓冲和 8.03125 MiB 压缩数据缓冲，向上取整为 25 MiB。该预算足以调度任意一个合法普通分包。并发度仍取决于分包大小和完成顺序。进程 RSS 还包括线程栈、分配器和 Zstd 上下文。大 STORED 帧的窗口可达 128 MiB。还原无需辅助临时文件，落盘时须为最终 APK 预留空间。

### 按包估算并发所需的预算

服务端可用 [apkr_budget.py](scripts/apkr_budget.py) 读取分包头和 STORED 帧的 Zstd 窗口信息，无需解压 APK。脚本支持 Python 3.9 及以上版本。

```sh
python3 scripts/apkr_budget.py app.apkr --threads 4
python3 scripts/apkr_budget.py ./packages --threads 4 --csv > budgets.csv
```

- `worker_budget_mib` 按最不利的帧完成顺序估算。当未完成任务少于指定线程数、队列有空位且下一帧可并行时，这个预算足以继续提交任务。
- `queue_budget_mib` 为填满整个调度队列预留空间，包括还未执行的任务。队列最多容纳 `min(2 × 线程数, 16)` 帧。

文件接口允许非相邻帧同时在途。流式接口按序写出，先解完的帧会保留输出缓冲，首帧和大 STORED 帧同步执行。两项估算只覆盖分包调度，无法预测进程峰值内存或最快还原时间。商店可用默认值作为实测起点。

## 验证用例

| 用例 | 检查内容 |
| --- | --- |
| [100 款签名 APK](benchmarks/android/cases.csv) | 用普通文件和管道分别还原，逐字节比对原 APK |
| [74 个公开 DEFLATE 正例](tests/deflate/README.md) | 每条码流验证 36 种列布局，逐字节对照压缩数据，包括填充位 |
| [真机结果复算](benchmarks/android/README.md) | 检查双机轮次、缓存驻留页和比对记录，复算还原耗时及峰值 RSS |

[应用验证程序](benchmarks/android/verify_apps.py) · [DEFLATE 验证程序](tests/deflate/verify.py) · [基准报告生成器](benchmarks/android/report.py)

## 商店接入

服务端用 CLI 将已签名的 APK 打包成 `.apkr`，发布到 CDN。Android 客户端通过一个 AAR 接入。**StorePack 提供两个还原接口，按安装器接收 APK 的方式选择。**

| Java 接口 | 适用场景 | 数据流向 |
| --- | --- | --- |
| `long restoreFile(File source, File target)` | 厂商极速安装，安装器能直接使用本地 APK 路径 | 已下载的 `.apkr` → 新的 `.apk` 文件 |
| `long restore(InputStream source, OutputStream target)` | 使用 Android 安装会话，或需要边下载边还原 | 本地文件流或网络响应流 → 顺序写入目标流 |

即使 `.apkr` 已经下载到本地，也可以用 `restore` 直接写入 `PackageInstaller.Session`，省去先生成一份 APK 再复制到会话目录的步骤。

### 引入 AAR 并配置还原任务

将 [StorePack Android AAR](android/demo/libs/storepack-android-0.7.1.aar) 放入应用模块的 `libs/` 目录，在 Gradle 中添加以下依赖。一个 AAR 覆盖 Android 7.0 及以上的 `armeabi-v7a` 和 `arm64-v8a`，已内置 Zstd 解码器。

```kotlin
dependencies {
    implementation(files("libs/storepack-android-0.7.1.aar"))
}
```

使用默认配置时可直接调用 `new StorePack()`。商店通常已从分发清单获得**原签名 APK 的字节数** `expectedApkBytes`，建议将其设为输出上限。`.apkr` 的下载大小不能用作这个上限。

```java
import android.content.pm.PackageInstaller;
import io.github.zzjzzj1.storepack.StorePack;
import java.io.File;
import java.io.FileInputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;

StorePack sdk = new StorePack.Builder()
        .setThreads(4)                    // 解码工作线程数，默认 4
        .setBufferBudgetMiB(40)           // 在途分包共享预算，最低 25 MiB，默认 40 MiB
        .setMaxApkBytes(expectedApkBytes) // 允许输出的最大 APK 字节数
        .build();
```

两个接口都是**同步阻塞调用**，请在工作线程执行。成功时返回实际写出的 APK 字节数。输出上限仅限制最大值，调用方仍需核对返回值。输入损坏、超出限制或读写出错时会抛出 `IOException`。

### 1. restoreFile 还原到本地 APK

适用于厂商的极速安装链路。下载器先完整保存 `base.apkr`，再将源文件和要生成的目标文件传给 SDK。多个工作线程可同时写入 APK 的不同位置。安装器能直接使用这个文件时，无需再复制到安装会话目录。

```java
File apkrFile = new File(downloadDir, "base.apkr");
File targetApk = new File(taskDir, "base.apk");

long written = sdk.restoreFile(apkrFile, targetApk);
if (written != expectedApkBytes) {
    throw new IOException("Unexpected APK size: " + written);
}
// 完成商店校验后，将 targetApk 交给厂商安装器。
```

每个任务使用独立、已创建且可写的私有目录 `taskDir`。SDK 保留源文件，拒绝覆盖已存在的目标文件。请等方法成功返回并核对大小后再使用目标文件。还原失败时丢弃本次任务的输出，避免误删已有文件。

### 2. restore 顺序写入安装会话

`restore` 从 `InputStream` 读取一个完整的 APKR，边读边并行解码，按原 APK 的字节顺序写入 `OutputStream`。它可以直接使用 [PackageInstaller.Session.openWrite](https://developer.android.com/reference/android/content/pm/PackageInstaller.Session#openWrite(java.lang.String,long,long)) 返回的输出流，无需在会话外另存一份 APK。

以下示例假设商店已为单个 APK 打开安装会话 `session`。`writeBaseApk` 是商店侧的辅助方法，两种输入来源共用这段写入逻辑。

```java
static void writeBaseApk(StorePack sdk, InputStream apkr,
                         PackageInstaller.Session session, long expectedApkBytes)
        throws IOException {
    try (OutputStream apk = session.openWrite("base.apk", 0, expectedApkBytes)) {
        long written = sdk.restore(apkr, apk);
        if (written != expectedApkBytes) {
            throw new IOException("Unexpected APK size: " + written);
        }
        session.fsync(apk); // 按需刷盘，传入 openWrite 返回的原始流
    }
}
```

**已下载到本地，边还原边写入会话。** 适合需要断点续传的下载器。待 `.apkr` 下载完整后，从文件开头读取。

```java
try (InputStream apkr = new FileInputStream(new File(downloadDir, "base.apkr"))) {
    writeBaseApk(sdk, apkr, session, expectedApkBytes);
}
```

**边下载边还原。** 以下示例中的 `connection` 是下载器为该 APKR 创建的 `HttpURLConnection`。响应体从 APKR 的首字节开始，在包尾返回 EOF。下载和还原可以并行进行，无需先把 `.apkr` 存到磁盘。

```java
try {
    if (connection.getResponseCode() != 200) {
        throw new IOException("Expected a full APKR response");
    }
    try (InputStream apkr = connection.getInputStream()) {
        writeBaseApk(sdk, apkr, session, expectedApkBytes);
    }
} finally {
    connection.disconnect();
}
```

SDK 在调用线程上读写两个流，不主动刷新或关闭它们。调用方负责关闭流并管理[安装会话](https://developer.android.com/reference/android/content/pm/PackageInstaller.Session)。

- **写入成功**后，关闭所有写入流，完成商店校验，再调用 `session.commit(statusReceiver)`。安装结果通过回调返回。
- **下载中断、还原异常或大小不符**时，调用 `session.abandon()` 放弃未提交的会话。重试时从 APKR 的开头重新还原。
- **释放资源**时，使用 try-with-resources 关闭 `session`。仅关闭会话对象不会清除已写入的数据。

[完整 Java 安装示例](android/examples/StoreInstall.java) · [参数与失败处理](android/README.md) · [Android APK 签名说明](https://source.android.com/docs/security/features/apksigning/v2)

应用商店接入、性能评估及集成支持可联系项目维护者，**微信 `zzj20010412zzh`**。

## 从源码构建

构建服务端 CLI 需要 Rust 工具链和目标平台的 C 编译器。Android 客户端可直接使用已发布的 AAR。需要自行构建 AAR 时，参见 [SDK 构建与验证](android/README.md#7-构建和验证)。

```sh
git clone https://github.com/zzjzzj1/storepack-apk.git
cd storepack-apk
cargo test --release --locked
cargo build --release --locked --bin storepack-apk
python3 scripts/smoke.py --binary target/release/storepack-apk
```

使用 MIT 许可证，允许商用。第三方组件遵循各自许可证，二进制发行包附带相应声明。[MIT 许可证](LICENSE) · [第三方声明](THIRD-PARTY.md) · [三端发布流程](.github/workflows/release.yml)
