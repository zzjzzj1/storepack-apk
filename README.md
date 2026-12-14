# StorePack APK

<!-- android-summary-start -->

StorePack APK 是面向 Android 应用商店全量分发的无损压缩库。服务端利用 APK 中已有的 DEFLATE 结构缩小下载包。客户端支持**边下载边还原、多线程解码和顺序流式写入**，可直接写入文件或 Android 安装会话。还原的 APK 与原签名文件逐字节一致。

在抖音、微信、支付宝、淘宝等 **100 款主流 Android 应用**上，StorePack 0.7.0 的下载总量比直接 Zstd 19 少 **8.55%**。每 100 MiB 原包的冷读还原中，REDMI K80 Ultra（高端机样本）多用 **112 ms**，一加 6T（低端机样本）多用 **239 ms**。

<!-- android-summary-end -->

[命令行工具](#快速开始) · [分发收益估算](#分发收益估算) · [真机基准](#真机基准) · [算法与文件格式](#算法与文件格式) · [验证用例](#验证用例) · [商店接入](#商店接入) · [更新日志](CHANGELOG.md)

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

单位为 ms，按每 100 MiB 原 APK 折算。先取每款应用 6 次正式测量的中位数，再将耗时相加并按原包总量换算。

| 设备 | 缓存 | 直接 Zstd 19 | StorePack 0.7.0 | 额外耗时 |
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

从 [GitHub Releases](https://github.com/zzjzzj1/storepack-apk/releases/latest) 下载对应平台的 CLI，或在仓库根目录执行以下命令，从源码构建并验证一个签名 APK。

```sh
cargo build --release --locked --bin storepack-apk
tool=./target/release/storepack-apk
"$tool" --version
"$tool" pack app.apk app.apkr --level 19 --threads 8
"$tool" restore app.apkr restored.apk --threads 4 --buffer-mib 40
cmp app.apk restored.apk
```

发布页提供各平台的独立 CLI 和 `SHA256SUMS`。解包后可直接运行 `./storepack-apk --help`，无需另装 Zstd。

| 运行环境 | 归档文件名后缀 |
| --- | --- |
| Linux，x86-64，静态链接 musl | `linux-x86_64.tar.gz` |
| Linux，ARM64，静态链接 musl | `linux-arm64.tar.gz` |
| macOS 11 及以上，Apple 芯片和 Intel 通用 | `macos-universal.tar.gz` |
| Android 7.0 及以上，arm64-v8a，16 KiB ELF 段对齐 | `android-arm64-v8a.tar.gz` |

### 在 Android 手机上运行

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
| `--buffer-mib` | restore | 40 | v4/v5 每次还原中所有在途分包共享的 I/O 缓冲预算，单位 MiB。本地文件还原会按剩余预算和 Zstd 窗口限制并发 |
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

### 实测选包与线上格式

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

```text
全局头       "APKRPL04" 或 "APKRPL05" (8 B) | 原 APK 长度 (u64 LE)
常规分包     mode:u8 | APK 输出长度:u32 | 解帧长度:u32 | 帧长:u32 | Zstd 帧
大 STORED    68:u8   | APK 输出长度:u64 | 帧长:u64 | Zstd 帧（v5）
…
分列帧解开   前六列长度 (6 × u32 LE)
             | 记录 | 原样字节 | 块头 | 连续数/标签 | 长度/旁列 | 距离 | 字面量
```

所有多字节整数采用小端。每包一个带内容长度和校验和的 Zstd 帧。模式 0 表示原字节，64–67 表示四种纯字节重排，分列模式按 `1 + distance_mode + 4 × sequence_mode + 16 × literal_bits` 编号。这些常规包最多还原 8 MiB APK，解帧后的列数据最多 16 MiB。模式 68 只携带一个大 STORED 条目或其连续切片，输出和压缩长度均为 64 位。只有出现模式 68 才写 v5，其余 APK 继续写 v4。客户端可读取 v1–v5 格式。[分包格式](src/packet.rs) · [STORED 解帧](src/stored.rs) · [兼容解码](src/global.rs)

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

`restore_stream` 同步还原首包，随后由工作线程并行解码，调用线程按 APK 顺序写出。每帧解完就释放临时缓冲，等待写出的帧只占用输出缓冲。只要预算和并发名额允许，就能继续读入下一帧。遇到大 STORED 帧时，先按序提交已读的分包，再用两个 128 KiB 缓冲区逐块读写。[顺序流调度](src/packet.rs)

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

`restore_file` 处理本地 v5 文件时，工作线程直接读写各自的 APK 区间，帧可以乱序完成。大 STORED 帧按 Zstd 窗口和 I/O 缓冲预留内存，超过预算时单独运行。[本地文件调度](src/file_restore.rs)

```text
原字节包预留   = 压缩帧长 + APK 输出长
重排包预留     = 解帧长度 + max(压缩帧长, APK 输出长)
在途分包数    ≤ min(2 × 工作线程数, 16)
在途预留之和  ≤ 本次还原的共享预算
```

**40 MiB 是在途缓冲预算。** 进程 RSS 还包括线程栈、分配器和 Zstd 上下文。22 级整条目单帧的窗口可达 128 MiB。v4/v5 还原无需辅助临时文件，落盘时须为最终 APK 预留空间。

## 验证用例

| 用例 | 检查内容 |
| --- | --- |
| [100 款签名 APK](benchmarks/android/cases.csv) | 用普通文件和管道分别还原，逐字节比对原 APK |
| [74 个公开 DEFLATE 正例](tests/deflate/README.md) | 每条码流验证 36 种列布局，逐字节对照压缩数据，包括填充位 |
| [真机结果复算](benchmarks/android/README.md) | 检查双机轮次、缓存驻留页和比对记录，复算还原耗时及峰值 RSS |

[应用验证程序](benchmarks/android/verify_apps.py) · [DEFLATE 验证程序](tests/deflate/verify.py) · [基准报告生成器](benchmarks/android/report.py)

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

读写回调都在调用线程执行。读回调返回 0 表示 EOF，负值表示 I/O 失败。返回状态为 0 时 `written` 才有效，流中途失败时应丢弃已写前缀。共享库名为 `libapk_replay`，导出 `apk_replay_*` 接口，Android 可通过 NDK/JNI 桥接。发布归档提供 CLI，共享库可从同一标签构建。[C 头文件](include/apk_replay.h) · [完整的 C 流式调用示例](examples/stream_benchmark.c)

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
