# StorePack APK

<!-- android-summary-start -->

StorePack APK 是面向 Android 应用商店全量分发的无损压缩库。服务端利用 APK 中已有的 DEFLATE 结构缩小下载包。客户端支持**边下载边还原、多线程解码和顺序流式写入**，可直接写入文件或 Android 安装会话。还原的 APK 与原签名文件逐字节一致。

在抖音、微信、支付宝、淘宝等 **100 款主流 Android 应用**上，StorePack 的下载总量比原 APK 少 **14.58%**，比直接 Zstd 19 少 **8.55%**。按每 100 MiB 原包折算，[真机冷读](#真机基准)时，REDMI K80 Ultra 的文件和流式还原分别比 Zstd JNI 多用 **37 ms** 和 **57 ms**，一加 6T 的文件和流式还原分别比 Zstd JNI 多用 **162 ms** 和 **209 ms**。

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

以 100 MiB 原包为例，按固定网速先下载再还原。下载时间按各方案的包体计算，还原时间采用真机冷读实测值。下表单位为秒，净省时间和比例均相对直接 Zstd 19。

| 设备 | 网速 | Zstd JNI | 文件还原 | 文件净省 | 流式还原 | 流式净省 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| REDMI K80 Ultra | 5 MiB/s | 18.838 | 17.277 | 1.561（**8.29%**） | 17.296 | 1.541（**8.18%**） |
| REDMI K80 Ultra | 10 MiB/s | 9.496 | 8.735 | 0.762（**8.02%**） | 8.754 | 0.742（**7.81%**） |
| 一加 6T | 5 MiB/s | 19.090 | 17.654 | 1.436（**7.52%**） | 17.701 | 1.389（**7.27%**） |
| 一加 6T | 10 MiB/s | 9.748 | 9.112 | 0.637（**6.53%**） | 9.159 | 0.590（**6.05%**） |

按单款应用的实际大小和冷读耗时计算，在两种网速、两台设备上，文件和流式接口都能缩短全部 100 款应用的下载与还原总用时。

以上估算不含网络波动、系统安装和首次启动。边下载边还原时，网络传输与解码可以重叠。

<!-- android-benefits-end -->

**首次激活。** 若每天有 100 万名广告用户开始下载，下载到首次打开的转化率提高 0.1 个百分点，每月可增加 3 万次激活。按每次净贡献 10 元估算，约为 30 万元/月。转化率提升需用商店 A/B 测试验证。

## 真机基准

<!-- android-benchmark-start -->

我们用 **StorePack Android 0.7.1 正式 AAR** 和 **Zstd JNI 1.5.7-12**，在一台高端机和一台低端机上交错测试了同一批 100 款应用。共 **7,200 次还原**，所有输出都在手机上与原签名 APK 逐字节比对，全部一致。

| 设备档位 | 机型 | 处理器 | 系统 | 逐应用结果 |
| --- | --- | --- | --- | --- |
| 高端机 | REDMI K80 Ultra | MT6991 | Android 17 | [100 款明细](benchmarks/android/redmi.md) |
| 低端机 | 一加 6T | 骁龙 845 | Android 10 | [100 款明细](benchmarks/android/oneplus.md) |

档位按本次还原任务的实测处理能力划分，仅代表这两台设备。

### 下载量

每款应用下载一次。100 款 APKR 均小于直接 Zstd，单款节省率中位数为 **8.41%**。

| 原 APK | 直接 Zstd 19 | StorePack | 相对 Zstd 少传 |
| ---: | ---: | ---: | ---: |
| 15.797 GiB | 14.756 GiB | 13.494 GiB | **1,292.55 MiB（8.55%）** |

### 每 100 MiB 原包的还原耗时

单位为 ms。每款应用、每种接口、每种缓存状态各测 6 次，取中位数后相加，再按原 APK 总大小折算。额外耗时相对 Zstd JNI，差值在四舍五入前计算。

| 设备 | 缓存 | Zstd JNI | 文件还原 | 文件额外 | 流式还原 | 流式额外 |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| REDMI K80 Ultra | 冷读 | 155.15 | 192.41 | +37.26 | 212.06 | +56.91 |
| REDMI K80 Ultra | 热读 | 108.43 | 180.42 | +71.99 | 195.95 | +87.52 |
| 一加 6T | 冷读 | 407.17 | 569.53 | +162.36 | 616.51 | +209.34 |
| 一加 6T | 热读 | 244.50 | 439.57 | +195.07 | 473.18 | +228.68 |

文件接口 `restoreFile` 并行写入新 APK 的目标偏移。流式接口 `restore` 按顺序写入输出流。两者都使用 4 个工作线程和 40 MiB 在途分包预算。Zstd JNI 单线程解码单帧文件。计时包含打开、还原、写入和关闭文件，不含下载、缓存准备、强制刷盘、校验和安装。

### 进程峰值 RSS

每格为**典型值 / 最高值**，单位为 MiB。典型值是各应用 6 次峰值中位数的中位数。最高值是该设备、缓存状态和接口下全部 600 次测量的最大值。

| 设备 | 缓存 | Zstd JNI | 文件还原 | 流式还原 |
| --- | --- | ---: | ---: | ---: |
| REDMI K80 Ultra | 冷读 | 101.22 / 103.05 | 121.50 / 127.11 | 125.26 / 131.39 |
| REDMI K80 Ultra | 热读 | 101.29 / 103.18 | 122.25 / 128.17 | 125.89 / 132.43 |
| 一加 6T | 冷读 | 83.04 / 94.38 | 101.36 / 109.15 | 102.58 / 110.11 |
| 一加 6T | 热读 | 83.13 / 94.35 | 102.01 / 110.92 | 102.78 / 113.03 |

RSS 覆盖整个 Android 进程，包括 ART、Java 堆、原生库、线程栈和解码缓冲区。40 MiB 只限制 StorePack 同时处理的分包缓冲，进程总内存还包括上述其他开销。

<!-- android-benchmark-end -->

[逐应用下载量](benchmarks/android/sizes.md) · [双机测量方法](benchmarks/android/README.md) · [汇总 CSV](benchmarks/android/results.csv) · [逐轮数据 CSV](benchmarks/android/trials.csv)

## 快速开始

**Android 客户端**引入 [StorePack Android 0.7.1 AAR](https://github.com/zzjzzj1/storepack-apk/releases/download/v0.7.1/storepack-android-0.7.1.aar)。安装器接收 APK 文件时用 `restoreFile`，直接写入安装会话时用 `restore`。[两个接口的用法](#商店接入) · [对比测试 Demo](android/demo/)

**服务端**使用与 SDK 配套的 [0.7.1 CLI](https://github.com/zzjzzj1/storepack-apk/releases/tag/v0.7.1)，将已签名的 APK 打包为 `.apkr`。在仓库根目录执行以下命令即可从源码构建，并验证打包和还原。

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

[打包流程](#从打包到还原) · [指令分列](#lz77-指令如何分列) · [分包边界](#如何选择分包边界) · [APKR 整体布局](#整体布局) · [分列帧布局](#分列帧的内部布局) · [并行和流式还原](#客户端如何并行和流式还原)

### 从打包到还原

APK 内的 DEX、资源或原生库经常已经按 ZIP DEFLATE 压缩。通用压缩器直接读取这些字节时，同一类信息散落在变长 Huffman 码和额外位中。StorePack 拆开这一层，把统计性质接近的字段集中起来交给 Zstd。客户端拿到原 Huffman 表和原 LZ77 决策，能够重写签名时的比特流。

```mermaid
flowchart LR
    A["已签名 APK<br/>读取 ZIP 目录"] --> D["可解析的 DEFLATE<br/>解码 Huffman<br/>将 LZ77 指令分列"]
    A --> R["其余字节<br/>含小型 STORED 条目"]
    A --> S["STORED 条目<br/>大于 8 MiB"]
    D --> P["普通分包<br/>用 Zstd 试压<br/>选择布局和边界"]
    R --> P
    S --> B["用 Zstd 按原序压缩<br/>整条目压成一帧<br/>或每 32 MiB 一帧"]
    P --> W["APKR<br/>按原序封装"]
    B --> W
    W --> F["restoreFile<br/>按偏移并行读写"]
    W --> I["restore<br/>并行解码，按序写出"]
    F --> O["还原签名 APK<br/>逐字节一致"]
    I --> O
    classDef wire fill:#e0f2fe,stroke:#0369a1,color:#082f49,stroke-width:2px
    class W wire
```

服务端通过中央目录定位单卷 ZIP/ZIP64 中未加密、方法为 8 的条目。对可解析的 DEFLATE 流处理 stored、fixed Huffman 和 dynamic Huffman 三种块。ZIP 头、中央目录、签名块、对齐间隙、其他方法的数据以及无法解析的条目按原字节保留。跨块匹配只需要记下原长度和距离，整个过程都无需展开匹配引用的数据，也无需重新搜索 LZ77 匹配。[ZIP 解析](src/zip.rs) · [DEFLATE 实现](src/deflate.rs) · [RFC 1951](https://www.rfc-editor.org/rfc/rfc1951.html)

### LZ77 指令如何分列

以两个相邻的 DEFLATE 块为例。`M(3, 4)` 表示从当前位置向前 4 字节处复制 3 字节。第一个匹配前有 `catA` 四个字面量，接下来的三个匹配前各有一个字面量。

```mermaid
flowchart LR
    H1["块 H1<br/>catA · M(3, 4) · B · M(3, 4)"] --> S["按字段分列"]
    H2["块 H2<br/>C · M(3, 4) · D · M(3, 4)"] --> S
    S --> H["块信息 · H1 和 H2<br/>各有 2 次匹配，尾部字面量均为 0"]
    S --> R["匹配前的字面量数 · 4　1　1　1"]
    S --> L["匹配长度 · 3　3　3　3"]
    S --> D["匹配距离 · 4　4　4　4"]
    S --> B["字面量 · c　a　t　A　B　C　D"]
    classDef lit fill:#e0f2fe,stroke:#0284c7,color:#0c4a6e
    classDef seq fill:#dcfce7,stroke:#16a34a,color:#14532d
    class B lit
    class R,L,D seq
```

分列后，四个长度 3 排在一起，四个距离 4 也排在一起。相同的模式在许多匹配中反复出现时，Zstd 更容易找到长重复串。实际的分列帧有七列，图中五类数据之外还有**记录列**和**原样字节列**。记录列描述输出区间的顺序，原样字节列保留无需变换的内容。

逐字节还原还要求保留同一含义的不同编码。比如匹配长度 258 可以由符号 284 或 285 表示，StorePack 会记住原来的写法。动态 Huffman 树也会保留构造码长表时的重复指令。[字段读取与写回](src/format.rs) · [Huffman 码表](src/huffman.rs)

### 三种可选的重排和紧凑编码

#### 1. 按原位置拆分字面量

服务端对字面量列尝试 `N = 1、2、4、8` 四种布局。用 `p` 表示字节在原始未压缩数据中的偏移。每读到一个字面量，就把它放进第 `p mod N` 列，然后让 `p` 增加 1。遇到匹配时，直接把匹配长度加到 `p` 上。

上例中，`A` 位于偏移 3。写过它以后，`p` 变成 4。接着 `M(3, 4)` 占用位置 4、5、6，所以 `B` 的位置是 7。继续推算，`C` 和 `D` 分别位于 11 和 15。取 `N = 4` 时，这四个位置除以 4 的余数都是 3。

```mermaid
flowchart LR
    L["字面量列<br/>c　a　t　A　B　C　D"] --> P{"p mod 4"}
    P -->|"位置 0"| L0["第 0 列　c"]
    P -->|"位置 1"| L1["第 1 列　a"]
    P -->|"位置 2"| L2["第 2 列　t"]
    P -->|"位置 3、7、11、15"| L3["第 3 列　A　B　C　D"]
    classDef lit fill:#e0f2fe,stroke:#0284c7,color:#0c4a6e
    classDef hit fill:#dcfce7,stroke:#16a34a,color:#14532d,stroke-width:2px
    class L,L0,L1,L2 lit
    class L3 hit
```

列内保持原顺序。对固定宽度的记录，相同位置的字节常常很相似，集中后更容易出现长重复串。例如从偏移 0 开始的连续字面量 `cAt1cBt2cCt3cDt4` 按 4 列拆开，就得到 `cccc`、`ABCD`、`tttt` 和 `1234`。若原顺序压得更小，服务端就保留原顺序。

客户端根据字面量个数和匹配长度推导 `p`，无需保存每个字面量的位置。启用分列时保存各列长度，跨分包的续片另记起始位置的低三位。DEFLATE stored 块的负载保持连续，放在字面量区域末尾。[字面量分列与逆变换](src/tokens.rs)

#### 2. 紧凑编码字面量个数、长度和距离

每次匹配前的字面量数记为 `run`，长度编码为 `length − 3`，距离编码为 `distance − 1`。服务端分别尝试独立存放、4+4 位和 3+5 位三种方式来表示前两个字段。以第一组 `catA · M(3, 4)` 为例，采用 3+5 位布局时，前两个字段可以装进同一个字节。

```mermaid
flowchart LR
    R["catA<br/>run = 4"] --> H["高 3 位<br/>100"]
    M["匹配 M(3, 4)"] --> L["低 5 位<br/>3 − 3 = 0 → 00000"]
    H --> T["标签字节<br/>10000000 = 0x80"]
    L --> T
    M --> D["距离单独编码<br/>4 − 1 = 3"]
    classDef seq fill:#dcfce7,stroke:#16a34a,color:#14532d
    classDef tag fill:#e0f2fe,stroke:#0284c7,color:#0c4a6e,stroke-width:2px
    class H,L seq
    class T tag
```

后三次匹配的 `run` 都是 1，标签都为 `0x20`。整列标签为 `0x80 0x20 0x20 0x20`，距离列为 `3 3 3 3`。字段达到对应位数的最大值时，标签保留该最大值，余量写入旁列。

距离另有三种候选表示，分别是变长整数、标签与低字节分列、包内高频距离索引。索引表最多收录 128 个常用距离，试压时把表本身也计入帧长。[标签与距离编码](src/tokens.rs)

#### 3. 重排纯复制区间

对于只含原始字节的常规分包，服务端会尝试按步长 2 或 4 分列，或集中存放每个 4 KiB 页的前 16 或 64 字节。下图中的 `H` 表示每页抽出的前缀，`B` 表示该页的剩余内容。

```mermaid
flowchart LR
    X["a₀　b₀　a₁　b₁　a₂　b₂"] -->|"按奇偶位置分列"| Y["a₀　a₁　a₂　b₀　b₁　b₂"]
    P["H₀　B₀　H₁　B₁　H₂　B₂"] -->|"集中页前缀"| Q["H₀　H₁　H₂　B₀　B₁　B₂"]
    classDef arranged fill:#e0f2fe,stroke:#0284c7,color:#0c4a6e
    class Y,Q arranged
```

较大区间先用页对齐样本筛选候选布局，再比较完整帧的大小。大 STORED 条目始终按原字节顺序交给 Zstd。[候选生成](src/packet_encode.rs) · [逆排列](src/packet.rs)

### 如何选择分包边界

服务端先以约 2 MiB 的原 APK 字节划分候选区间，大 DEFLATE 条目在完整块边界处分片，过大的单块可以转为分段原字节。

每个常规区间先按原字节顺序直接压成 Zstd 帧（模式 0）。含 DEFLATE 数据的区间最多试压 `4 × 3 × 3 = 36` 种分列组合。只有新帧更小时才替换当前帧。整包大小还受分包边界和帧头开销影响。

随后试压相邻区间的合并方案，在已测单包与双包之间用动态规划选择总下载字节数最小的路径。首包单独保留，客户端可尽早输出。算法的最优性限于实际测过的路径。[分片与候选路径选择](src/packet_encode.rs)

例如，首包之后还有三个相邻区间 A、B、C。图中的边表示一次试压，数字是假设的分包大小，已包含帧头。节点标出到达该边界时的最小累计大小。

```mermaid
flowchart LR
    S["首包之后<br/>从 0 开始"] ==>|"A · 70 KiB"| A["到 A 末尾<br/>70 KiB"]
    A -->|"B · 50 KiB"| B["到 B 末尾<br/>110 KiB"]
    S -->|"合并 AB · 110 KiB"| B
    B -->|"C · 60 KiB"| C["到 C 末尾<br/>165 KiB"]
    A ==>|"合并 BC · 95 KiB"| C
    classDef chosen fill:#dcfce7,stroke:#16a34a,color:#14532d,stroke-width:2px
    class S,A,C chosen
    linkStyle 0,4 stroke:#16a34a,stroke-width:3px
```

三个区间分别压缩共 180 KiB。合并 AB 后再写 C 需要 170 KiB，**单独写 A，再合并 BC 只需 165 KiB**。这就是为什么要比较完整路径。

记 `cost[i]` 为前 `i` 个区间的最小累计大小，`size` 为含帧头的实测字节数。初值 `cost[0] = 0`。每一步比较 `cost[i−1] + size(i)` 和 `cost[i−2] + size(i−1, i)`，仅当相邻区间允许合并且已试压时才考虑第二项。大 STORED 帧单独计算大小，不参与相邻合并。

### APKR 文件结构

#### 整体布局

一份 `.apkr` 由一个文件头和一串连续的分包组成。文件头记录原 APK 的长度，客户端在写出数据前检查该长度是否超过上限。分包的排列顺序与原 APK 中对应的字节区间一致。

下图以三个分包为例。从上到下依次是文件头、分包 A、分包 B 和分包 C。每个分包内部从左到右依次是帧头和一个 Zstd 帧。

```mermaid
flowchart TB
    H["APKR 文件头<br/>含原 APK 长度"]
    subgraph A["常规分包 A"]
        direction LR
        AH["帧头 · 13 B"] --> AZ["Zstd 帧 A"]
    end
    subgraph B["大 STORED 分包 B"]
        direction LR
        BH["帧头 · 17 B"] --> BZ["Zstd 帧 B"]
    end
    subgraph C["常规分包 C"]
        direction LR
        CH["帧头 · 13 B"] --> CZ["Zstd 帧 C"]
    end
    H --> A --> B --> C
    classDef head fill:#e0f2fe,stroke:#0284c7,color:#0c4a6e
    classDef payload fill:#dcfce7,stroke:#16a34a,color:#14532d
    class H,AH,BH,CH head
    class AZ,BZ,CZ payload
    style A fill:transparent,stroke:#94a3b8
    style B fill:transparent,stroke:#94a3b8
    style C fill:transparent,stroke:#94a3b8
```

帧头记录了压缩帧长，读完当前帧就到达下一个分包或文件末尾。没有大 STORED 条目的 APK 只生成常规分包。

#### 分包类型与解码路径

客户端读取分包首字节，按编码模式选择解码方式。

```mermaid
flowchart LR
    P["APKR 中的分包"] --> R["常规分包<br/>13 字节帧头"]
    P --> S["大 STORED 分包<br/>17 字节帧头"]
    R -->|"模式 0"| A["Zstd 解帧"]
    R -->|"模式 64–67"| B["Zstd 解帧<br/>还原字节顺序"]
    R -->|"分列模式"| C["Zstd 解帧<br/>按列读取并重放 DEFLATE"]
    S -->|"模式 68"| D["按块解压 Zstd"]
    A --> O["对应的 APK 字节区间"]
    B --> O
    C --> O
    D --> O
    classDef output fill:#dcfce7,stroke:#16a34a,color:#14532d
    class O output
```

Zstd 帧带有内容长度和校验和。帧头中的多字节整数都按小端存储。

| 分包类型 | 帧头字段，按写入顺序排列 |
| --- | --- |
| 常规分包 | 模式 `u8`、APK 输出长度 `u32`、解帧长度 `u32`、压缩帧长 `u32` |
| 大 STORED 分包 | 模式 `68`（`u8`）、APK 输出长度 `u64`、压缩帧长 `u64` |

常规分包最多还原 8 MiB APK，解帧后的列数据最多 16 MiB。大 STORED 分包只携带一个条目或其连续切片。[分包格式](src/packet.rs) · [STORED 解帧](src/stored.rs) · [帧解码](src/decode.rs)

#### 分列帧的内部布局

分列模式的编号为 `1 + distance_mode + 4 × sequence_mode + 16 × literal_bits`。对这类分包解开外层 Zstd 后，得到一张列长表和七列数据。下图按实际存放顺序排列。

```mermaid
flowchart LR
    T["列长表<br/>6 × u32"] --> A["① 记录<br/>② 原样字节<br/>③ 块头"]
    A --> B["④ 连续数或标签<br/>⑤ 长度或旁列<br/>⑥ 距离"]
    B --> C["⑦ 字面量"]
    classDef meta fill:#fef3c7,stroke:#d97706,color:#78350f
    classDef seq fill:#dcfce7,stroke:#16a34a,color:#14532d
    classDef lit fill:#e0f2fe,stroke:#0284c7,color:#0c4a6e
    class T meta
    class B seq
    class C lit
```

列长表用 24 字节记录前六列的长度。客户端按表切出这六列，余下的字节就是字面量列。还原时按记录列给出的顺序，从各列取出当前区间需要的内容。[分列帧写入](src/packet_encode.rs) · [分列帧读取](src/format.rs)

### 客户端如何加速还原

以 `B · M(3, 4)` 为例，客户端可以把最后一个字面量和随后的匹配一起写入。即使各字段都占用允许的最大位数，合计也只有 63 位。

```mermaid
flowchart LR
    B["字面量码<br/>最多 15 位"] --> V["合并到一个 64 位整数<br/>15 + 20 + 28 = 63 位"]
    L["长度码与附加位<br/>最多 15 + 5 位"] --> V
    D["距离码与附加位<br/>最多 15 + 13 位"] --> V
    V --> W["一次写入位缓冲区"]
    classDef packed fill:#e0f2fe,stroke:#0284c7,color:#0c4a6e,stroke-width:2px
    class V packed
```

| 匹配前的字面量数 | 写入方式 |
| --- | --- |
| `run = 0` | 只写匹配 |
| `run = 1` | 合写字面量和匹配 |
| `run = 2` | 先写第一个字面量，再合写第二个字面量和匹配 |
| `run > 2` | 批量写前 `run − 1` 个字面量，再合写最后一个字面量和匹配 |

例如 `A B C D E M(3, 4)`，先独立拼出 `AB` 和 `CD`，合并为 `ABCD` 一次写入，再把 `E` 和匹配一起写入。四个字面量最多占 60 位。原序和分列布局都按这个顺序写回，不足四个的部分逐个处理。

- **少读旁列。** 连续数与长度都能装进标签时直接取值。使用分列距离时，一次读取 8 个标签，按最高位的前缀和定位各自的低字节。剩下不足 8 个的距离逐个读取。[字段还原](src/tokens.rs)
- **少算重复的编码。** 固定树复用长度表。动态树在块内匹配数达到 257 时预计算长度码和附加位，小块按需计算。长度 258 的两种写法仍分开处理。对已校验的距离，用前导零计数、移位和掩码计算距离符号和附加位，再从当前块的 Huffman 表取码字。[匹配回放](src/deflate.rs)
- **减少写位次数。** 合写时只提交完整字节。输出区间剩余空间足够时一次写 8 字节，未满一字节的位留在累加器中。到达片段尾部时只写有效字节。[位写入器](src/bytes.rs)

### 客户端如何并行和流式还原

同一份 `.apkr` 可以交给任一接口。输入和输出都是本地文件时，使用 `restoreFile`。从网络流读取或向安装会话写入时，使用 `restore`。包内是否包含大 STORED 条目不影响这个选择。

#### 本地文件还原

`restoreFile(source, target)` 从帧头读出压缩长度和输出长度。累加前者得到下一帧的输入位置，累加后者得到下一段 APK 的写入位置。工作线程可以独立读取、解码并写回互不重叠的区间。任一帧完成就释放其预留的预算。[本地文件调度](src/file_restore.rs)

例如，A、B、C 三个分包的输出长度分别为 2、1、3 MiB。假设预算只允许两个分包同时执行，B 先完成时就能腾出空间处理 C。

```mermaid
sequenceDiagram
    participant IO as 调用线程
    participant A as 工作线程 1
    participant B as 工作线程 2
    participant Out as 目标 APK
    IO->>A: 提交 A
    activate A
    IO->>B: 提交 B
    activate B
    B->>Out: 从 2 MiB 处写入 B
    B-->>IO: 释放 B 的预算
    deactivate B
    IO->>B: 提交 C
    activate B
    B->>Out: 从 3 MiB 处写入 C
    deactivate B
    A->>Out: 从文件开头写入 A
    deactivate A
    Note over IO,Out: 完成顺序为 B、C、A，文件内容仍按 A、B、C 排列
```

下一帧的**输入偏移**等于当前帧头的起点加上帧头长度和压缩帧长度。下一帧的**输出偏移**等于当前输出起点加上当前帧的 APK 输出长度。所有帧写完并校验通过后，SDK 才将输出发布到目标路径。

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

| 分包类型 | 预留方式 |
| --- | --- |
| 原字节包 | 压缩帧长 + APK 输出长度 |
| 重排或分列包 | 解帧长度 + `max(压缩帧长, APK 输出长度)` |
| 大 STORED 分包，文件接口 | 256 KiB 读写缓冲 + Zstd 窗口。超过共享预算时独占执行 |
| 大 STORED 分包，流式接口 | 单独执行，使用 256 KiB 读写缓冲，另需 Zstd 窗口 |

在途分包数最多为 `min(2 × 工作线程数, 16)`。即使还有空闲线程，调度器也要等剩余预算足够才会提交下一帧。例如文件接口有 40 MiB 预算，三个在途分包各预留 12 MiB，下一个分包需要 8 MiB。

```mermaid
flowchart LR
    A["已预留 36 MiB<br/>剩余 4 MiB"] --> B["下一帧需要 8 MiB<br/>暂时等待"]
    B -->|"任一帧归还 12 MiB"| C["剩余 16 MiB"]
    C -->|"提交下一帧"| D["已预留 32 MiB<br/>剩余 8 MiB"]
    classDef paused fill:#fef3c7,stroke:#d97706,color:#78350f
    classDef ready fill:#dcfce7,stroke:#16a34a,color:#14532d
    class B paused
    class D ready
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
