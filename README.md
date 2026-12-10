# StorePack APK

StorePack APK 是面向 Android 应用商店全量分发的无损压缩库。服务端利用 APK 内已有的 DEFLATE 结构压缩下载包，客户端通过多线程流式还原，交付与原始签名 APK 逐字节一致的文件。在实测应用上，下载总体积比原包小约 **15%**，比直接使用 Zstd 再小约 **8.5%**，手机端冷读还原的典型额外耗时约为 **0.25 秒**。

[下载命令行工具](https://github.com/zzjzzj1/storepack-apk/releases/latest) · [分发收益估算](#分发收益估算) · [算法与文件格式](#算法与文件格式) · [真机基准](#真机基准) · [商店接入](#商店接入)

## 分发收益估算

**每年节省 500 万元 CDN 费用，需要多少次 APK 下载？** 以平均 **100 MiB** 的完整 APK 为例，如果商店目前直发原包，改用 StorePack 后，按峰值带宽计费，约需 **35.89 亿次/年（日均 983 万次）**。若按流量计费，约需 **31.14 亿次/年（日均 853 万次）**。

按 20 款实测应用的总字节比例折算，同一份 100 MiB 原包经直接 Zstd 压缩后为 92.97 MiB，经 StorePack 压缩后为 85.05 MiB。下表按一年 365 天和未舍入的字节比例反推，次数均为估算值。[实测样本与方法](#真机基准)

| 现有分发方案 | 单次少传 | CDN 计费方式 | 年省 500 万元所需年下载量 | 对应日均下载量 |
| --- | ---: | --- | ---: | ---: |
| 原始 APK 直发 | 14.95 MiB | 峰值带宽 | 35.89 亿次 | 983 万次 |
| 原始 APK 直发 | 14.95 MiB | 流量 | 31.14 亿次 | 853 万次 |
| 直接 Zstd 压缩 | 7.91 MiB | 峰值带宽 | 67.78 亿次 | 1,857 万次 |
| 直接 Zstd 压缩 | 7.91 MiB | 流量 | 58.81 亿次 | 1,611 万次 |

带宽模型假设节省的流量与 CDN 计费高峰重合，峰值带宽降幅为日均降幅的 2 倍，单价为 0.48 元/(Mbps·天)，1 Mbps = 10⁶ bit/s。流量模型按 0.11 元/GiB 计费，1 GiB = 1024 MiB。按商店的计费方式选取对应行，令 `S` 为单次少传的 MiB 数。

```text
峰值带宽计费所需日均下载次数 = 5,000,000 ÷ (365 × S × 2²⁰ × 8 ÷ 10⁶ ÷ 86,400 × 2 × 0.48)
按流量计费所需日均下载次数   = 5,000,000 ÷ (365 × S ÷ 1024 × 0.11)
所需年下载次数             = 所需日均下载次数 × 365
```

下载次数统计完整交付的 APK，包括首次安装、全量升级和差分更新回退到全量包的下载。成功分发差分补丁的升级按实际补丁字节数另算。

**下载到可安装的等待时间。** 仍以 100 MiB 原包为例，假设先下载、再还原。总等待时间等于下载字节数除以有效下载速度，再加上端侧还原时间。将实测各应用的冷读还原中位数相加，按原包总大小折算到每 100 MiB，直接 Zstd 约需 0.142 秒，StorePack 约需 0.283 秒，原包直发可直接交给安装器。

| 有效下载速度 | StorePack 下载并还原 | 比原始 APK 直发缩短 | 比直接 Zstd 缩短 |
| --- | ---: | ---: | ---: |
| 5 MiB/s | 17.29 秒 | **2.71 秒** | **1.44 秒** |
| 10 MiB/s | 8.79 秒 | **1.21 秒** | **0.65 秒** |

两列节省时间均已计入端侧还原耗时的差异。若后续安装和首次启动耗时相同，表中的差值也适用于整条链路。采用边下载边还原的接入方式时，可实测从发起下载到 APK 可安装的耗时。大包可直接用实测字节差估算，例如王者荣耀较直接 Zstd 单次少传 33.03 MiB，在 5–10 MiB/s 下仅下载阶段即可缩短约 3.30–6.61 秒。

**广告获客与首次激活。** 缩短等待时间可能减少用户在首次打开前的流失。可将同一渠道开始下载的新安装用户随机分流，在相同的广告归因窗口比较「开始下载 → 首次打开」的转化率。举例而言，若每天有 100 万名广告用户开始下载，激活率从 20.0% 升至 20.1%（提升 0.1 个百分点），则每月可增加 **3 万次首次激活**（100 万 × 30 × 0.001）。若每次新增激活的净贡献为 10 元，对应 **30 万元/月**。实际估算时，激活率提升取商店 A/B 实测值，单次净贡献取商店自己的业务数据。

## 快速开始

从 Releases 下载对应架构的压缩包。每份压缩包都包含独立可执行文件 `storepack-apk`、README 和许可证。CLI 自带 Zstd。

| 运行环境 | v0.4.0 下载 |
| --- | --- |
| Linux，x86-64，静态链接 musl | [linux-x86_64.tar.gz](https://github.com/zzjzzj1/storepack-apk/releases/download/v0.4.0/storepack-apk-v0.4.0-linux-x86_64.tar.gz) |
| Linux，ARM64，静态链接 musl | [linux-arm64.tar.gz](https://github.com/zzjzzj1/storepack-apk/releases/download/v0.4.0/storepack-apk-v0.4.0-linux-arm64.tar.gz) |
| macOS 11 及以上，Apple 芯片和 Intel 通用 | [macos-universal.tar.gz](https://github.com/zzjzzj1/storepack-apk/releases/download/v0.4.0/storepack-apk-v0.4.0-macos-universal.tar.gz) |
| Android 7.0 及以上，arm64-v8a，16 KiB ELF 段对齐 | [android-arm64-v8a.tar.gz](https://github.com/zzjzzj1/storepack-apk/releases/download/v0.4.0/storepack-apk-v0.4.0-android-arm64-v8a.tar.gz) |

```sh
# 在 Linux x86-64 上解包。其他平台替换归档文件名即可。
mkdir -p storepack-cli
tar -xzf storepack-apk-v0.4.0-linux-x86_64.tar.gz -C storepack-cli

# 服务端将已经签名的完整 APK 转为分发文件
./storepack-cli/storepack-apk pack app.apk app.apkr --level 19 --threads 8

# 客户端还原，用同一输入核对每个输出字节
./storepack-cli/storepack-apk restore app.apkr restored.apk --threads 4 --buffer-mib 32
cmp app.apk restored.apk
```

### 在 Android 手机上运行

先在电脑上用本机版本打包生成 `app.apkr`，再将 Android 版可执行文件和分发文件传到手机。下面的 `restore` 在手机 CPU 上执行，`adb pull` 只在还原完成后取回结果。

```sh
mkdir -p android-cli
tar -xzf storepack-apk-v0.4.0-android-arm64-v8a.tar.gz -C android-cli
device_dir=$(adb shell 'mktemp -d /data/local/tmp/storepack.XXXXXX' | tr -d '\r')
adb push android-cli/storepack-apk app.apkr "$device_dir/"
adb shell "cd '$device_dir' && chmod 755 storepack-apk && ./storepack-apk restore app.apkr restored.apk --threads 4 --buffer-mib 32"
adb pull "$device_dir/restored.apk" from-phone.apk
cmp app.apk from-phone.apk
```

### 命令和资源参数

```text
storepack-apk pack    INPUT.apk  OUTPUT.apkr [--level N] [--threads N]
storepack-apk restore INPUT.apkr OUTPUT.apk  [--threads N] [--buffer-mib N] [--max-bytes N]
storepack-apk --version
storepack-apk --help
```

| 参数 | 命令 | 默认值 | 含义 |
| --- | --- | ---: | --- |
| `--level` | pack | 19 | 每个候选帧的 Zstd 压缩等级。服务端可以用更多 CPU 时间换取较小包体 |
| `--threads` | 两者 | 0 | 0 让 Rayon 自动选择工作线程数。服务端与手机可分别设定 |
| `--buffer-mib` | restore | 32 | v4 单次还原中所有在途分包共享的缓冲预算，单位 MiB。低于单包需求时会返回错误 |
| `--max-bytes` | restore | 4294967296 | 本次可生成的 APK 最大字节数。已发布 CLI 均为 64 位，可按商店清单中的文件大小设置 |

两条命令都要求目标文件名尚未被占用。CLI 在目标目录顺序写临时输出，成功后发布为最终文件名，失败时回收临时输出。下载包发布文件的 SHA-256 见 Releases 的 `SHA256SUMS`。编解码流程自身使用格式检查和 Zstd 帧校验。

## 算法与文件格式

### 从已签名 APK 到分发文件

APK 内的 DEX、资源或原生库经常已经按 ZIP DEFLATE 压缩。通用压缩器直接读取这些字节时，同一类信息散落在变长 Huffman 码和额外位中。StorePack 拆开这一层，把统计性质接近的字段集中起来交给 Zstd。客户端拿到原 Huffman 表和原 LZ77 决策，能够重写签名时的比特流。

```mermaid
flowchart LR
    A["已签名 APK"] --> Z["读取 ZIP / ZIP64 目录"]
    Z --> H["可处理的 DEFLATE 条目"]
    Z --> R["其余原始字节"]
    H --> T["解读 Huffman 符号<br/>保留 LZ77 长度与距离"]
    T --> C["分列并试压候选表示"]
    R --> C
    C --> P["按实际帧大小选布局与分包"]
    P --> W["APKRPL04 分发文件"]
    W --> D["客户端并行解帧和重放"]
    D --> O["按顺序写回原始签名 APK"]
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
第二项只用于允许合并且已经试压的相邻区间。
```

```text
全局头       "APKRPL04" (8 B) | 原 APK 长度 (u64 LE)
分包 0       mode:u8 | APK 输出长度:u32 | 解帧长度:u32 | 帧长:u32 | Zstd 帧
分包 1       mode:u8 | APK 输出长度:u32 | 解帧长度:u32 | 帧长:u32 | Zstd 帧
…
分列帧解开   前六列长度 (6 × u32 LE)
             | 记录 | 原样字节 | 块头 | 连续数/标签 | 长度/旁列 | 距离 | 字面量
```

所有多字节整数采用小端。每包一个带内容长度和校验和的 Zstd 帧。模式 0 表示原字节，64–67 表示四种纯字节重排，分列模式按 `1 + distance_mode + 4 × sequence_mode + 16 × literal_bits` 编号。单包最多还原 8 MiB APK，解帧后的列数据最多 16 MiB。客户端检查长度、帧边界、列消耗、总输出和 EOF。当前编码器写 v4，解码器还可读取 v1–v3；旧全局单帧格式在流式读取时可能暂存列数据。[v4 实现](src/packet.rs) · [兼容解码](src/global.rs) · [Zstandard 帧格式](https://www.rfc-editor.org/rfc/rfc8878.html)

### 客户端如何并行和流式还原

调用线程同步处理首包，立即将结果交给写入方。之后读入独立帧，工作线程并行解帧、逆排列、用原码表重写 DEFLATE 位。排在后面的分包即使先算完，也会等前面的输出提交后再写。输入只需支持顺序读，输出只需支持顺序写。

```mermaid
sequenceDiagram
    participant IO as 调用线程
    participant A as 工作线程 A
    participant B as 工作线程 B
    participant Out as 输出端
    IO->>Out: 同步还原并写出包 0
    IO->>A: 包 1
    IO->>B: 包 2
    B-->>IO: 包 2 已完成，等待包 1
    A-->>IO: 包 1 已完成
    IO->>Out: 写包 1，释放其预算
    IO->>Out: 写包 2，释放其预算
```

```text
原字节包预留   = 压缩帧长 + APK 输出长
重排包预留     = 解帧长度 + max(压缩帧长, APK 输出长)
在途分包数    ≤ min(2 × 工作线程数, 16)
在途预留之和  ≤ 本次还原的共享预算
```

默认 32 MiB 是分包缓冲预算，进程 RSS 还包括线程栈、分配器和 Zstd 上下文。工作线程在解帧后释放压缩输入，再分配重放输出。较大缓冲使用匿名映射，用完后归还操作系统。v4 顺序还原的辅助临时文件为 **0 字节**，若写入磁盘仍须为最终 APK 预留空间。短读、短写和输出背压由流接口处理。[缓冲分配和有序提交](src/packet.rs)

## 真机基准

同一组已签名 base APK，两种服务端均用 Zstd 1.5.7、等级 19。直接 Zstd 使用一个帧和一个解压线程，StorePack 使用 v4 分包、4 个工作线程和 32 MiB 共享预算。两者均在同一台 REDMI K80 Ultra（Android 17，ARM64）上从文件读取并写回 APK。下表采用原应用清单中包名精确匹配的 20 款样本。

<!-- android-benchmark-start -->

20 款应用各下载一次，原始 APK 合计 **3,777.17 MiB**，直接 Zstd 为 **3,511.60 MiB**，StorePack 为 **3,212.65 MiB**。相对原包节省 **14.95%**，相对直接 Zstd 再省 **298.95 MiB（8.51%）**。按应用配对，冷读还原额外耗时的中位数为 **247 ms**。

| 应用 | 版本 | 原包 MiB | Zstd MiB | StorePack MiB | 较 Zstd 节省 | 冷读 Zstd ms | 冷读 StorePack ms |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| WPS Office | 26.11.2 | 169.55 | 154.56 | 139.30 | 9.88% | 231 | 417 |
| 唯品会 | 9.89.7 | 99.52 | 90.38 | 79.78 | 11.73% | 147 | 221 |
| 钉钉 | 9.0.10 | 365.89 | 321.48 | 303.78 | 5.51% | 532 | 1015 |
| 百度地图 | 22.3.0 | 218.24 | 204.50 | 187.52 | 8.30% | 306 | 466 |
| 番茄小说 | 7.4.7.32 | 146.41 | 136.25 | 124.11 | 8.91% | 212 | 454 |
| 支付宝 | 12.12.62.8000 | 178.10 | 176.01 | 163.16 | 7.30% | 237 | 510 |
| 京东 | 16.2.50 | 76.49 | 72.27 | 67.41 | 6.73% | 122 | 197 |
| 网易云音乐 | 9.6.40 | 160.51 | 149.68 | 137.18 | 8.35% | 230 | 481 |
| 美团外卖 | 8.87.2 | 61.64 | 58.86 | 52.91 | 10.11% | 93 | 155 |
| 美团 | 12.71.202 | 84.43 | 77.72 | 71.20 | 8.39% | 128 | 260 |
| 微博 | 16.12.1 | 181.01 | 165.84 | 153.20 | 7.62% | 246 | 427 |
| 快手 | 14.11.10.51626 | 182.33 | 174.96 | 160.74 | 8.13% | 242 | 507 |
| 今日头条 | 19.5.0 | 203.39 | 183.92 | 167.04 | 9.18% | 287 | 577 |
| 抖音 | 41.5.0 | 338.92 | 318.23 | 293.01 | 7.93% | 484 | 1086 |
| 淘宝 | 10.69.0 | 73.72 | 69.50 | 63.19 | 9.07% | 114 | 212 |
| 微信 | 8.0.80 | 273.06 | 262.38 | 236.49 | 9.87% | 375 | 920 |
| QQ | 9.3.90 | 384.05 | 362.69 | 335.95 | 7.37% | 520 | 1160 |
| QQ 浏览器 | 20.8.7.7039 | 168.27 | 155.58 | 141.67 | 8.94% | 246 | 498 |
| 喜马拉雅 | 9.5.37.3 | 168.49 | 158.21 | 141.85 | 10.34% | 237 | 415 |
| 哔哩哔哩 | 9.22.0 | 243.17 | 218.59 | 193.17 | 11.63% | 383 | 720 |

每款每项先取六轮中位数，再对所有应用取中位数。「单轮最高」取全部正式资源轮次的最大值。

| 输入缓存 | 解码器 | 典型峰值 CPU | 单轮最高 CPU | 典型峰值 RSS | 单轮最高 RSS |
| --- | --- | ---: | ---: | ---: | ---: |
| 冷读 | Zstd · 单线程 | 100.0% | 100.0% | 10.66 MiB | 10.90 MiB |
| 冷读 | StorePack · 4 个工作线程 | 455.2% | 495.4% | 29.56 MiB | 32.30 MiB |
| 热读 | Zstd · 单线程 | 100.0% | 100.0% | 10.80 MiB | 11.07 MiB |
| 热读 | StorePack · 4 个工作线程 | 454.1% | 490.0% | 29.87 MiB | 32.11 MiB |

<!-- android-benchmark-end -->

冷读要求输入文件页缓存驻留率为 0%，热读要求 100%。还原计时从打开文件至完成所有写入，排除 ADB 传输和后续同步落盘。耗时与资源分别测量，每批每款每种配置预热一次，正式测六轮，每轮均在手机上逐字节验证。峰值 CPU 为进程在任意连续 20 ms 内的最高调度占用，100% 代表一个逻辑核；4 个工作线程可以和负责读写的调用线程同时执行。峰值内存为内核报告的进程 RSS 高水位。[逐轮数据与复现方法](benchmarks/android/README.md)

| Mac 大包样本 | 原包 MiB | 直接 Zstd MiB | StorePack MiB | 直接 Zstd 还原 | StorePack 还原 | StorePack 峰值 RSS |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 王者荣耀 12.1.1.1 | 1,667.04 | 1,551.90 | 1,518.87 | 554 ms | 708 ms | 34.3 MiB |
| 2 GiB 合成容量样本 | 2,064.00 | 1,580.74 | 1,548.22 | 458 ms | 799 ms | 34.8 MiB |

Mac 数据来自 Apple M5 Pro，热缓存文件到文件五轮中位数，StorePack 使用 4 线程；王者荣耀使用 Zstd 19，合成样本使用 Zstd 3。合成样本在 ZIP 中加入可重复的 STORED 资源，适合验证超过 2 GiB 时的流式行为。[Mac 测量记录](benchmarks/macos-large.json)

### 哪些变换贡献了体积收益

抖音 41.5.0，Zstd 19。所有组均保留 Huffman 字段分列、字面量按原始偏移择优和原字节压缩候选。每组均重新选择包边界，表中是完整分发文件大小。

| 连续数与长度紧凑编码 | 距离紧凑编码 | 关闭纯复制区间重排 | 开启纯复制区间重排 |
| --- | --- | ---: | ---: |
| 关 | 关 | 306.115 MiB | 306.040 MiB |
| 开 | 关 | 301.065 MiB | 300.989 MiB |
| 关 | 开 | 298.239 MiB | 298.164 MiB |
| 开 | 开 | 293.082 MiB | 293.006 MiB |

单独检验字面量布局时，其余优化均开启。抖音按原顺序保存字面量得到 296.770 MiB，按字面量序号分列得到 296.723 MiB，按原始未压缩位置择优得到 293.006 MiB。王者荣耀相同三组分别为 1,526.312、1,525.927、1,518.871 MiB。匹配长度造成的位置跳跃会改变字面量所属的列，这正是两种分列实验的区别。[消融实验字节数](benchmarks/ablation.json)

## 商店接入

服务端在 APK 完成签名后生成 `.apkr` 并发布到 CDN。客户端根据分发元数据选择兼容解码器，以预期 APK 大小设置输出上限，将输出交给暂存文件或安装会话。成功返回后再提交安装，由 Android 或商店原有流程验证 APK 签名。Zstd 帧校验用于检测传输损坏。应用商店接入、性能评估及集成支持可联系项目维护者，**微信 `zzj20010412zzh`**。[Android APK 签名说明](https://source.android.com/docs/security/features/apksigning/v2)

### Rust

```toml
[dependencies]
apk_replay = { package = "storepack-apk", git = "https://github.com/zzjzzj1/storepack-apk.git", tag = "v0.4.0" }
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
    Codec::with_stream_budget(4, 32 << 20)
}
```

`Codec::pack` 是服务端入口，可以持有完整输入、候选分包和压缩结果。`restore_stream` 适合手机端。全量内存接口 `restore` 和 `restore_into` 也可供能够提供完整输入/输出缓冲区的调用方使用。[Rust 公共接口](src/lib.rs)

### C / JNI

```c
#include "apk_replay.h"

int restore_download(apk_replay_read_fn read_fn, void *source,
                     apk_replay_write_fn write_fn, void *sink,
                     uint64_t apk_limit, uint64_t *written) {
    return apk_replay_restore_stream(read_fn, source, write_fn, sink,
                                     apk_limit, 4, 32u << 20, written);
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
