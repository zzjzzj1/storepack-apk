# StorePack APK

**O4 预览版** · [试用步骤](#选择-o4) · [Android AAR](android/demo/libs/storepack-android-0.11.0-preview.1.aar) · [分组与重排原理](docs/o4.md) · [100 款应用包体对比](benchmarks/android/sizes.md)

<!-- android-summary-start -->
StorePack APK 是面向 Android 应用商店全量分发的无损压缩库。服务端把已签名 APK 打包为 `.apkr`，客户端可**边下载边还原**，输出与原签名 APK 逐字节一致。O1～O3 可以直接写入 Android 安装会话，O4 通过并发下载和定位写入生成本地 APK。

在抖音、微信、美团等 **100 款主流应用**上，相比直接 Zstd 19，原签名包的总下载量分别减少 **8.55%（O1）**、**17.74%（O2）**、**22.48%（O3）** 和 **25.71%（O4）**。

> **[O4 预览](docs/o4.md)** 优先减小下载包。服务端把相似记录排在一起，按组使用 Brotli 压缩。在原签名包上比 O3 再少 **4.16%**。在 100 款 DEX 和 SO 免压缩模拟包上，O4 比直接 Zstd 19 少传 **20.01%**，比 O3 再少 **5.01%**。支持单路响应和多路分组下载，输出需要可定位文件。[试用方法](#选择-o4) · [逐应用包体](benchmarks/android/sizes.md)

> **需要直接写入安装会话，且 DEX 和 SO 均免压缩时，推荐 O3。** 在 100 款免压缩模拟包上，O3 的总下载量比直接 Zstd 19 少 **15.79%**，比 O2 少 **3.91%**。
>
> 其中 20 款在 3 台手机上做了热读测试。按每 100 MiB 输入折算，4 线程 O3 文件还原比单线程 Zstd JNI 少用 **63.4～81.3 ms**。[查看文件和流式还原耗时](benchmarks/android/)
<!-- android-summary-end -->

| 打包模式 | 适合的商店 | 推荐接入方式 |
| --- | --- | --- |
| **O1**（默认） | 希望**保留现有下载链路**，优先控制还原耗时和内存预算 | 沿用整包下载、断点续传和重试逻辑。下载完 `.apkr` 后，在安装前调用 [`restoreFile`](#1-restorefile-还原到本地-apk) 或 [`restore`](#2-restore-顺序写入安装会话) |
| **[O2](#o2-怎样处理-dex-和-so)** | 需要比 O3 更细的重试粒度、更低的分包预算，或更看重本地还原速度 | 按条目独立封装 DEX 和 SO。可用 `restoreFile` 整包还原，也可按帧[分片下载](#服务端分片下载) |
| **[O3](docs/o3.md)** | 希望减小下载量，同时保留顺序流式输出 | 完整下载后用 [`restoreFile`](#1-restorefile-还原到本地-apk)。支持分片时，搭配 `split --parts auto` [边下载边还原](#3-分段还原)，中断后[复用本地缓存](#断网后如何续传) |
| **[O4](docs/o4.md)** | 能定位写入本地 APK，希望进一步压小下载包 | 使用本分支 CLI 和[预览 AAR](android/demo/libs/storepack-android-0.11.0-preview.1.aar)。支持整包文件、单条网络响应或[多组并发下载](android/README.md#o4-分组下载与恢复)，输出须为可定位文件 |

O1 保留原始 LZ77 匹配决策。O2 进一步利用 DEX 和 ARM64 SO 的结构压缩数据。O3 将相邻记录分组，让 Zstd 跨记录匹配重复内容，并为需要重建的 DEFLATE 流选择预测器。O4 沿用 O3 的记录，增加相似性重排与独立 Brotli 分组。客户端自动识别格式。

若仅 DEX 免压缩，部分 SO 仍用 DEFLATE，客户端可能需要重建 SO 的压缩流。建议用实际签名包对比 O2 和 O3 的下载量与还原耗时。

**[正式版 CLI 和 AAR（O1～O3）](https://github.com/zzjzzj1/storepack-apk/releases/tag/v0.10.0)** · [O3 打包与分片](#选择-o3) · [O3 技术方案](docs/o3.md) · [O4 文件还原](docs/o4.md)

[Android SDK](android/README.md) · [Demo](android/demo/) · [命令行工具](#快速开始) · [分发收益估算](#分发收益估算) · [真机基准](#真机基准) · [算法与文件格式](#算法与文件格式) · [验证用例](#验证用例) · [商店接入](#商店接入) · [下载版本](https://github.com/zzjzzj1/storepack-apk/releases/latest)

## 分发收益估算

<!-- android-benefits-start -->
按 100 款原签名包的总字节数折算，每分发 100 MiB APK，直接使用 Zstd 19 需传输 93.41 MiB。下表估算在这个基础上使用 StorePack 能节省的 CDN 费用。

[小米 2025 年报](https://ir.mi.com/system/files-encrypted/nasdaq_kms/assets/2026/04/28/5-29-08/Xiaomi%202025%20AR_EN.pdf#page=14)披露其全球智能手机出货量为 1.652 亿台。以这一规模为例，假设每台新机下载 30 款应用，平均原包为 100 MiB，全年共 49.56 亿次全量下载。估算只计新增设备，未计存量设备的下载。

| 模式 | 每次下载 | 每次少传 | 每年少传 | 按流量年省 | 按峰值带宽年省 |
| --- | ---: | ---: | ---: | ---: | ---: |
| O1 | 85.42 MiB | 7.99 MiB | 36.88 PiB | **425 万元** | **369 万元** |
| O2 | 76.84 MiB | 16.57 MiB | 76.50 PiB | **882 万元** | **766 万元** |
| O3 | 72.41 MiB | 21.00 MiB | 96.94 PiB | **1,118 万元** | **970 万元** |
| O4 | 69.40 MiB | 24.01 MiB | 110.84 PiB | **1,278 万元** | **1,109 万元** |

假设流量单价为 0.11 元/GiB，或按峰值带宽计费，每天每 Mbps 为 0.48 元，峰值降幅为平均带宽降幅的 2 倍。两种估算不能相加，实际费用取决于商店覆盖率、应用构成和计费合同。

### 下载与还原用时

下表使用同一批 20 款真机样本的原签名包大小和热读耗时，折算为每 100 MiB APK。假设先下载到本地再还原，耗时等于下载量除以网速加上还原时间。括号内为相对同组 Zstd JNI 的缩短比例，负数表示总用时增加。

| 档位 | 设备 | 5 MiB/s · Zstd | 下载 + 文件还原 | 10 MiB/s · Zstd | 下载 + 文件还原 |
| --- | ---: | ---: | ---: | ---: | ---: |
| O1 | REDMI K80 Ultra | 18.79 s | 17.27 s（8.08%） | 9.46 s | 8.74 s（7.59%） |
| O1 | vivo S15 Pro | 18.86 s | 17.41 s（7.67%） | 9.52 s | 8.88 s（6.78%） |
| O1 | 一加 6T | 18.92 s | 17.49 s（7.58%） | 9.58 s | 8.95 s（6.60%） |
| O2 | REDMI K80 Ultra | 18.79 s | 16.12 s（14.20%） | 9.45 s | 8.43 s（10.80%） |
| O2 | vivo S15 Pro | 18.86 s | 16.62 s（11.89%） | 9.52 s | 8.93 s（6.26%） |
| O2 | 一加 6T | 18.93 s | 16.77 s（11.37%） | 9.59 s | 9.09 s（5.27%） |
| O3 | REDMI K80 Ultra | 18.79 s | 15.42 s（17.94%） | 9.45 s | 8.14 s（13.91%） |
| O3 | vivo S15 Pro | 18.86 s | 15.99 s（15.20%） | 9.52 s | 8.71 s（8.50%） |
| O3 | 一加 6T | 18.93 s | 16.15 s（14.69%） | 9.59 s | 8.87 s（7.55%） |

<details>
<summary>先下载到本地再用流式接口还原的估算</summary>

| 档位 | 设备 | 5 MiB/s · Zstd | 下载 + 流式还原 | 10 MiB/s · Zstd | 下载 + 流式还原 |
| --- | ---: | ---: | ---: | ---: | ---: |
| O1 | REDMI K80 Ultra | 18.79 s | 17.29 s（7.97%） | 9.46 s | 8.76 s（7.37%） |
| O1 | vivo S15 Pro | 18.86 s | 17.45 s（7.45%） | 9.52 s | 8.92 s（6.34%） |
| O1 | 一加 6T | 18.92 s | 17.54 s（7.32%） | 9.58 s | 9.00 s（6.08%） |
| O2 | REDMI K80 Ultra | 18.79 s | 16.76 s（10.81%） | 9.45 s | 9.07 s（4.06%） |
| O2 | vivo S15 Pro | 18.86 s | 17.46 s（7.42%） | 9.52 s | 9.77 s（-2.59%） |
| O2 | 一加 6T | 18.93 s | 17.89 s（5.51%） | 9.59 s | 10.20 s（-6.31%） |
| O3 | REDMI K80 Ultra | 18.79 s | 15.99 s（14.92%） | 9.45 s | 8.71 s（7.90%） |
| O3 | vivo S15 Pro | 18.86 s | 16.68 s（11.56%） | 9.52 s | 9.40 s（1.30%） |
| O3 | 一加 6T | 18.93 s | 17.13 s（9.48%） | 9.59 s | 9.85 s（-2.72%） |

</details>

表中不含网络波动、系统安装和首次启动。使用 O2、O3 分发需要重建 DEFLATE 的条目时，推荐[分片下载，边下载边还原](#3-分段还原)。实际重叠时间取决于下载和写入速度。
<!-- android-benefits-end -->

**首次激活。** 假设每天有 100 万名用户点击广告后开始下载，下载到首次打开的转化率提高 0.1 个百分点，按 30 天计算可多带来 3 万次激活。实际转化率变化需要商店通过 A/B 测试验证。

## 真机基准

<!-- android-benchmark-start -->
### 100 款应用的总下载量

同一款应用分别使用原签名包和 DEX/SO 免压缩模拟包。每一列均以同一批输入直接使用 Zstd 19 压缩后的总字节数为基线。模拟包只用于测试，未重新签名。

| 分发方式 | 原签名包 | 较 Zstd 19 节省 | 免压缩模拟包 | 较 Zstd 19 节省 |
| --- | ---: | ---: | ---: | ---: |
| 原始 APK | 15.80 GiB | — | 33.27 GiB | — |
| 直接 Zstd 19 | 14.76 GiB | — | 12.95 GiB | — |
| O1 | 13.49 GiB | 8.55% | 12.80 GiB | 1.15% |
| O2 | 12.14 GiB | 17.74% | 11.35 GiB | 12.36% |
| O3 | 11.44 GiB | 22.48% | 10.91 GiB | 15.79% |
| O4 | 10.96 GiB | 25.71% | 10.36 GiB | 20.01% |

[逐应用包体](benchmarks/android/sizes.md) · [原包、Zstd 及 O1～O3 字节数](benchmarks/android/cases.csv) · [O4 字节数及校验值](benchmarks/android/o4.csv)

### Android SDK 热读还原耗时

本表为 SDK 0.10.0 的 O1～O3 热读数据。O4 仅列包体结果，真机耗时待补充。

20 款应用在每台设备上各测 6 轮。每轮交错执行 Zstd JNI、文件还原和流式还原。先取各应用的中位耗时，再按累计 APK 字节数折算为**每 100 MiB 的毫秒数**。各档的 Zstd JNI 数据来自各自的同组对照，差值为 StorePack 减去 Zstd JNI。

#### 原签名包

| 档位 | 设备 | Zstd JNI | 文件还原 | 文件差值 | 流式还原 | 流式差值 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| O1 | REDMI K80 Ultra | 118.7 | 202.8 | +84.1 | 223.4 | +104.7 |
| O1 | vivo S15 Pro | 186.8 | 342.6 | +155.7 | 384.2 | +197.4 |
| O1 | 一加 6T | 248.3 | 417.0 | +168.7 | 466.7 | +218.4 |
| O2 | REDMI K80 Ultra | 118.4 | 744.9 | +626.4 | 1381.7 | +1263.2 |
| O2 | vivo S15 Pro | 186.7 | 1238.2 | +1051.5 | 2081.1 | +1894.3 |
| O2 | 一加 6T | 254.5 | 1396.3 | +1141.8 | 2506.9 | +2252.4 |
| O3 | REDMI K80 Ultra | 118.6 | 860.0 | +741.4 | 1427.8 | +1309.3 |
| O3 | vivo S15 Pro | 186.6 | 1433.4 | +1246.8 | 2119.1 | +1932.5 |
| O3 | 一加 6T | 256.8 | 1588.8 | +1332.0 | 2574.3 | +2317.5 |

#### DEX/SO 免压缩模拟包

需要顺序输出且 DEX 和 SO 均免压缩时，优先推荐 O3。O2 和 O3 都省去了重建这些条目 DEFLATE 流的工作，O3 还可以跨条目压缩重复内容。仅 DEX 免压缩、SO 仍用 DEFLATE 时，建议用实际签名包单独测试。

| 档位 | 设备 | Zstd JNI | 文件还原 | 文件差值 | 流式还原 | 流式差值 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| O2 | REDMI K80 Ultra | 271.2 | 143.6 | -127.7 | 268.6 | -2.6 |
| O2 | vivo S15 Pro | 418.3 | 252.0 | -166.3 | 405.2 | -13.1 |
| O2 | 一加 6T | 495.8 | 339.5 | -156.3 | 595.4 | +99.7 |
| O3 | REDMI K80 Ultra | 271.3 | 207.9 | -63.4 | 314.6 | +43.4 |
| O3 | vivo S15 Pro | 417.4 | 336.2 | -81.3 | 465.8 | +48.4 |
| O3 | 一加 6T | 494.7 | 418.0 | -76.7 | 633.1 | +138.4 |

使用 4 线程 StorePack 和单线程 Zstd JNI，热读前确认输入页已全部驻留。计时包括解码和输出文件写入，不含强制刷盘、网络传输或系统安装。每次还原均与输入 APK 逐字节比对。

O1、O2、O3、O4 的默认[分包预算](#分包预算)分别为 40、100、133、178 MiB。预算约束在途缓冲区，进程内存还包括线程栈、解码器和运行时开销。

[REDMI K80 Ultra](benchmarks/android/redmi.md) · [vivo S15 Pro](benchmarks/android/vivo.md) · [一加 6T](benchmarks/android/oneplus.md) · [测试方法与原始记录](benchmarks/android/)
<!-- android-benchmark-end -->

## 快速开始

**Android 客户端**引入 [Demo 随附的预览 AAR](android/demo/libs/storepack-android-0.11.0-preview.1.aar)，支持 O1～O4。完整文件可调用 `restoreFile`。下载时同步还原 O4，可用 `restoreToFile` 或 [O4 分组会话](android/README.md#o4-分组下载与恢复)。需要顺序写入 Android 安装会话时，可用 O1～O3。[接口选择](#商店接入) · [对比测试 Demo](android/demo/)

**服务端**使用预览分支的 CLI。以下命令把签名 APK 压成 O4，按默认四线程还原后与输入逐字节比较。默认打包模式为 O1，指定 `-O2`、`-O3` 或 `-O4` 可选择相应模式。

```sh
git clone --branch preview/o4 https://github.com/zzjzzj1/storepack-apk.git
cd storepack-apk
cargo build --release --locked --bin storepack-apk
tool=./target/release/storepack-apk
"$tool" --version
"$tool" pack /path/to/app.apk app.apkr -O4 --threads 8
"$tool" restore app.apkr restored.apk --threads 4
cmp /path/to/app.apk restored.apk
```

[正式版下载页](https://github.com/zzjzzj1/storepack-apk/releases/tag/v0.10.0)提供 O1～O3 的独立 CLI 和 `SHA256SUMS`。O4 需要本分支的 CLI 和 SDK。

| 运行环境 | 归档文件名后缀 |
| --- | --- |
| Linux，x86-64，静态链接 musl | `linux-x86_64.tar.gz` |
| Linux，ARM64，静态链接 musl | `linux-arm64.tar.gz` |
| macOS 11 及以上，Apple 芯片和 Intel 通用 | `macos-universal.tar.gz` |
| Android 7.0 及以上，arm64-v8a，16 KiB ELF 段对齐 | `android-arm64-v8a.tar.gz` |

### 在手机上验证 CLI 输出

以下示例使用正式版 O1～O3。准备好 `app.apk`、对应的 `app.apkr` 和 Android 版 CLI 归档。以下命令在手机上完成还原，并把结果取回电脑比对。

```sh
set -e
mkdir -p android-cli
tar -xzf storepack-apk-v0.10.0-android-arm64-v8a.tar.gz -C android-cli
device_dir=$(adb shell 'mktemp -d /data/local/tmp/storepack.XXXXXX' | tr -d '\r')
test -n "$device_dir"
adb push android-cli/storepack-apk app.apkr "$device_dir/"
adb shell "cd '$device_dir' && chmod 755 storepack-apk && ./storepack-apk restore app.apkr restored.apk --threads 4"
adb pull "$device_dir/restored.apk" from-phone.apk
cmp app.apk from-phone.apk
```

### 命令和资源参数

```text
storepack-apk pack    INPUT.apk  OUTPUT.apkr [-O1|-O2] [--level N] [--threads N] [--chunk-stored true|false]
storepack-apk pack    INPUT.apk  OUTPUT.apkr -O3 [--level N] [--threads N] [--frame-mib N|--single-frame]
storepack-apk pack    INPUT.apk  OUTPUT.apkr -O4 [--quality N] [--threads N] [--group-mib N] [--reorder auto|always|never]
storepack-apk split   INPUT.apkr OUTPUT_DIR  --parts N|auto
storepack-apk restore INPUT.apkr|O4_PARTS_DIR OUTPUT.apk [--threads N] [--buffer-mib N] [--max-bytes N]
storepack-apk --version
storepack-apk --help
```

| 参数 | 命令 | 默认值 | 含义 |
| --- | --- | ---: | --- |
| `-O1` / `-O2` / `-O3` / `-O4` | pack | `-O1` | O1 保留 LZ77 决策。O2 额外尝试 DEX 和 ARM64 SO 结构变换。O3 在此基础上选择预测器并分组压缩。O4 通过独立 Brotli 分组支持按相似性重排 |
| `--level` | pack | O1/O2 为 19，O3 为 22 | 外层 Zstd 压缩等级。O3 选择记录时的试压等级最高为 19 |
| `--frame-mib` | pack | 128 | O3 每个外层帧的目标 APK 输出量，单位 MiB。按完整记录对齐，与下载字节数不同 |
| `--single-frame` | pack | 关闭 | O3 整包共用一个 Zstd 帧，与 `--frame-mib` 互斥，只能从整包起点重新还原 |
| `--quality` | pack | 11 | O4 的 Brotli 质量等级，范围 0～11 |
| `--group-mib` | pack | 56 | O4 每组的目标记录字节数，以变换后的 MiB 计，范围 1～128 |
| `--reorder` | pack | `auto` | O4 的 `auto` 比较原序和相似性布局。`never` 保留原序，`always` 只尝试相似性布局 |
| `--chunk-stored` | pack | true | 仅用于 O1/O2。对大于 8 MiB 的普通 ZIP STORED 条目，每 32 MiB 压成一帧。设为 `false` 时使用一个连续帧。O2 为每个入选的 DEX 和 SO 条目单独编码一帧 |
| `-n` / `--parts` | split | 必填 | 指定 1 到原包外层帧数之间的整数，或用 `auto` 为每个外层帧生成一片。O4 按完整组划分并共享目录 |
| `--threads` | pack / restore | 自动 / 4 | 省略或传 0 时，服务端由 Rayon 选择线程数，客户端使用 4 个工作线程。正整数显式指定线程数 |
| `--buffer-mib` | restore | O1 为 40，O2 为 100，O3 为 133，O4 为 178 | 在途分包共享预算，单位 MiB。最低可设置 25 MiB，O3 的最低需求取决于包体，O4 最低 46 MiB |
| `--max-bytes` | restore | 4294967296 | 允许还原的 APK 最大字节数。64 位 CLI 默认允许 4 GiB，建议按可信清单中的原 APK 大小设置 |

CLI 只创建新的文件或目录，成功后才将临时输出改为目标名称。打包时的分帧方式与客户端线程数可独立配置。

```sh
tool=./storepack-apk
"$tool" pack game.apk game-chunked.apkr --level 19 --chunk-stored true
"$tool" pack game.apk game-single.apkr --level 19 --chunk-stored false
"$tool" restore game-chunked.apkr game-restored.apk --threads 2 --buffer-mib 32
cmp game.apk game-restored.apk
```

### 服务端分片下载

O4 的 `split` 会写出一份共享目录和一组 `.spg` 数据文件，使用[分组会话](android/README.md#o4-分组下载与恢复)并发还原。下文的独立 APKR 分片适用于 O1～O3。

`split` 将已有的 O1、O2 或 O3 包拆成独立 APKR。每片包含连续的完整帧，可以单独下载、重试和还原。以下示例为每个外层帧生成一片，输出目录须尚未创建。

```sh
tool=./target/release/storepack-apk
"$tool" split app.apkr app-parts --parts auto
cat app-parts/manifest.json
"$tool" restore app-parts/part-0000.apkr first.bin
```

当原包至少有 8 帧时，可用 `--parts 8` 指定分成 8 片。`split` 检查包头、帧头和长度，按原顺序复制压缩数据，不解压或重新压缩。它只在外层帧之间切分，在所有恰好分成 N 片的连续划分中，使最大片的下载字节数最小。大 STORED 帧、O2 帧内分段条目和 O3 外层帧都保持完整。分片数超过帧数时，命令报错并给出帧数。N 为 1 时分片与原包逐字节相同。所有分片合计比原包多 `16 × (N − 1)` 字节，另有一份 JSON 清单。

例如，一个 APKR 有 4 个帧，下载大小分别为 3、5、7 和 1 MiB。切成两片时，可以得到两个各含 8 MiB 帧数据的独立包。写入位置由各帧**还原后的长度**决定。

```mermaid
flowchart LR
    F["APKR<br/>4 个连续帧"] --> A["分片 0<br/>帧 0 和 1"]
    F --> B["分片 1<br/>帧 2 和 3"]
    A --> C["写入工作文件<br/>从偏移 0 开始"]
    B --> D["写入工作文件<br/>从第 0 片的输出末尾开始"]
    C --> E["检查所有区间<br/>交付完整 APK"]
    D --> E
```

`manifest.json` 的 `version` 为 1，顶层 `apkrLength` 和 `apkLength` 分别为原始 APKR 和签名 APK 的总字节数，`frameCount`、`partCount` 为总帧数和分片数。`parts` 按 APK 输出顺序排列，每项包含下列字段。所有偏移从 0 开始，长度单位为字节。

| 分片字段 | 含义 |
| --- | --- |
| `index`、`file` | 从 0 开始的序号和分片文件名，例如 `part-0000.apkr` |
| `apkrLength` | 单片实际下载大小，包含该片的独立文件头 |
| `apkOffset`、`apkLength` | 还原后在原 APK 中的起点和长度，写入区间为 `[apkOffset, apkOffset + apkLength)` |
| `sourceOffset`、`sourceLength` | 这组帧在原始 APKR 中的起点和长度，不含分片文件头 |
| `frameCount` | 该片包含的完整帧数 |

每片还原得到原 APK 的一段字节，不能单独安装。顺序接入时，按 `index` 依次调用 `restoreSegment(input, output)`，共用同一个输出流。并发接入时，用下面的[分段接口](#3-分段还原)按 `apkOffset` 写入同一工作文件。所有片完成后再校验并交付整包。直接拼接带文件头的 `.apkr` 分片会产生无效的归档。

Rust 服务端可用 [`plan_split` 或 `plan_split_auto`](src/packet/split.rs) 读取索引，再用 `SplitPart::write_to` 单独写出所需分片。规划和复制期间应保持源文件不变。分片过程不验证压缩数据的校验和，分发前应验证实际还原结果。

### 选择 O2

`-O2` 选择变换策略，`--level` 独立控制外层 Zstd 压缩级别。服务端可以为同一个 APK 生成两个候选包，按实际下载大小和目标设备耗时选择下发版本。下发前应校验还原结果。

```sh
tool=./target/release/storepack-apk
for mode in O1 O2; do
    "$tool" pack app.apk "app-$mode.apkr" "-$mode" --level 19 --threads 8
    "$tool" restore "app-$mode.apkr" "checked-$mode.apk"
    cmp app.apk "checked-$mode.apk" || exit 1
done
wc -c app-O1.apkr app-O2.apkr
```

Rust 接口 `pack` 和 `pack_with_options` 使用 O1。选择 O2 时调用 `pack_with_optimization`。客户端通过文件或流式接口自动识别打包模式。

```rust
use apk_replay::{Codec, Optimization, PackOptions};

let server = Codec::for_packing(8)?;
let (wire, stats) = server.pack_with_optimization(
    &apk, PackOptions::default(), Optimization::O2,
)?;
```

CLI 的 `structured_entries` 统计采用结构化分包的条目数，`structured_stored_entries` 是其中以 ZIP STORED 存储的条目数。直接压缩原字节的独立帧不计入这两个数。

### 选择 O3

O3 把相邻记录合并到同一条 Zstd 数据流，默认使用压缩级别 22。服务端按 APK 原始顺序分组，在记录之间选择切点。客户端顺序解开每个外层帧，并行还原帧内记录。

**默认以 128 MiB 的 APK 输出量为分组目标。** 例如，300 MiB 的原 APK 通常分成 3 帧，每帧还原约 100 MiB。每帧可独立解码，`split --parts auto` 为每帧生成一个可单独重试的下载分片。

```sh
tool=./target/release/storepack-apk
"$tool" pack app.apk app-O3.apkr -O3 --threads 8
"$tool" restore app-O3.apkr checked-O3.apk
cmp app.apk checked-O3.apk && "$tool" split app-O3.apkr app-O3-parts --parts auto
```

```rust
use apk_replay::{Codec, O3Options};

let server = Codec::for_packing(8)?;
let (wire, stats) = server.pack_o3(&apk, O3Options::default())?;
```

希望缩小失败后的重放范围时，可用 `--frame-mib 64` 调整目标。使用 `--single-frame` 时整包只有一个独立解码起点，仍支持帧内并行，Zstd 窗口上限仍为 32 MiB。O3 默认每次还原使用 133 MiB 的在途缓冲预算，按需分配。[O3 压缩原理](docs/o3.md#服务端如何组合记录) · [调度与内存](docs/o3.md#客户端调度与内存) · [断点续传](docs/o3.md#断网与进程重启)

### 选择 O4

O4 适合安装器可以直接使用本地 APK 的商店。它复用 O3 的记录，把能互相匹配的内容放到同一个 Brotli 组。服务端分别试压原序和重排布局，计入目录开销后选择较小的一份。

假设四条记录的原顺序是 A、B、C、D。A 和 C 的指令相似，B 和 D 包含重复字符串。把相似的记录放在一起，后面的记录就有机会引用前面的字节。客户端按目录写回原位置，两组可以并行处理。

```mermaid
flowchart LR
    R["原 APK 记录<br/>A · B · C · D"] --> S["服务端按相似性重排"]
    S --> X["Brotli 组 0<br/>A · C"]
    S --> Y["Brotli 组 1<br/>B · D"]
    X --> W["按目录定位写入"]
    Y --> W
    W --> A["还原后的 APK<br/>A · B · C · D"]
```

**边下载边还原。** `restoreToFile` 读取一条网络响应，解出一条记录就可以写入，无需等到整组下载完成。多路下载使用同一个 `O4Session`，不同线程分别解码独立组。默认 178 MiB 缓冲预算可调度最多四个组。需要顺序写入安装会话时，请选 O1～O3。

```sh
set -e
tool=./target/release/storepack-apk
"$tool" pack app.apk app-O4.apkr -O4 --threads 8
"$tool" restore app-O4.apkr checked-O4.apk --threads 4
cmp app.apk checked-O4.apk
"$tool" split app-O4.apkr app-O4-parts --parts auto
"$tool" restore app-O4-parts checked-parts.apk
cmp app.apk checked-parts.apk
```

[排序算法、文件布局和预算](docs/o4.md) · [Android 分组下载和中断恢复](android/README.md#o4-分组下载与恢复)

## 算法与文件格式

[打包流程](#从打包到还原) · [O2 结构变换](#o2-怎样处理-dex-和-so) · [O3 分组压缩](docs/o3.md) · [O4 分组与重排](docs/o4.md) · [指令分列](#lz77-指令如何分列) · [分包边界](#如何选择分包边界) · [APKR 整体布局](#整体布局) · [分列帧布局](#分列帧的内部布局) · [并行和流式还原](#客户端如何并行和流式还原)

### 从打包到还原

APK 内的 DEX、资源或原生库经常已经按 ZIP DEFLATE 压缩。通用压缩器直接读取这些字节时，同一类信息散落在变长 Huffman 码和额外位中。默认 O1 拆开这一层，把统计性质接近的字段集中起来交给 Zstd。客户端拿到原 Huffman 表和原 LZ77 决策，能够重写签名时的比特流。

```mermaid
flowchart LR
    A["签名 APK<br/>按 ZIP 目录定位负载"] --> B["O1<br/>分列 DEFLATE 指令"]
    A --> C["O2<br/>增加 DEX / SO 结构变换"]
    A --> D["O3<br/>选择预测器并组织记录"]
    B --> E["按分包独立压缩"]
    C --> E
    D --> G["同组记录共享 Zstd 历史"]
    E --> W["APKR"]
    G --> W
    W --> F["文件接口<br/>并行定位写入"]
    W --> I["O1～O3 流式接口<br/>按序交付"]
    A --> J["O4<br/>记录重排与 Brotli 分组"]
    J --> K["APKR<br/>共享目录与独立组"] --> F
    F --> O["签名 APK<br/>逐字节一致"]
    I --> O
    classDef wire fill:#e0f2fe,stroke:#0369a1,color:#082f49,stroke-width:2px
    class W,K wire
```

O1 通过中央目录定位单卷 ZIP/ZIP64 中未加密、方法为 8 的条目。对可解析的 DEFLATE 流处理 stored、fixed Huffman 和 dynamic Huffman 三种块。ZIP 头、中央目录、签名块、对齐间隙、其他方法的数据以及无法解析的条目按原字节保留。跨块匹配只需要记下原长度和距离，整个过程都无需展开匹配引用的数据，也无需重新搜索 LZ77 匹配。[ZIP 解析](src/zip.rs) · [DEFLATE 实现](src/deflate.rs) · [RFC 1951](https://www.rfc-editor.org/rfc/rfc1951.html)

### O2 怎样处理 DEX 和 SO

O2 单独处理 ZIP 目录中非空、未加密且采用 STORED 或 DEFLATE 的 `.dex` 和 `.so` 条目。**每个入选条目的负载占一个独立的 Zstd 帧**，仍对应最终 APK 中一段连续的字节。不同条目可并行处理，其余资源、ZIP 头、对齐和签名数据沿用 O1。

[DEX 字符串与索引示例](docs/o2.md#dex) · [ARM64 地址归一化示例](docs/o2.md#arm64-so) · [DEFLATE 重建示例](docs/o2.md#重建原始-deflate-流) · [开源实现与参考资料](docs/o2.md#开源实现与参考资料)

**服务端**对比原有 ZIP 负载与结构化表示。纠错数据也计入下载大小。

```mermaid
flowchart LR
    S["STORED 明文"] --> T["DEX 索引分列<br/>ARM64 地址变换"]
    D["DEFLATE 负载"] --> P["展开匹配"]
    P --> T
    P --> C["原块信息<br/>预测与纠错"]
    T --> Z["整帧试压<br/>逐字节验证"]
    C --> Z
    R["原 ZIP 负载"] --> Z
    Z --> F["一个 Zstd 帧"]
    classDef frame fill:#e0f2fe,stroke:#0369a1,color:#082f49
    class F frame
```

**客户端**按帧类型选择还原路径。只有使用结构变换的 DEFLATE 条目需要重建压缩流。

```mermaid
flowchart LR
    F["一个 Zstd 帧"] --> R["还原结构化数据"]
    F --> A["直接解出原负载"]
    R --> S["STORED<br/>写出明文"]
    R --> D["DEFLATE<br/>校正 LZ77 决策<br/>按原码表写码"]
    D --> O["原 APK 字节区间"]
    S --> O
    A --> O
    classDef frame fill:#e0f2fe,stroke:#0369a1,color:#082f49
    class F frame
```

- **DEX** 字符串采用共享前缀和带结束符的后缀。方法头的四个计数合并为 16 位，超出部分单独保存。指令中的引用按用途分列。当前记录具备类数据和代码目录时，成员可以用类内排名表示。跨段记录的残片按原字节保存。[DEX 实现](src/structured/dex.rs) · [成员目录](src/structured/dex/directory.rs)
- **ARM64 SO** 在小端 AArch64 ELF 的可执行区中保留 `B`、`BL` 各自的操作码，为重复目标试压局部字典。`ADRP` 只按当前 PC 归一化页地址。加减和访存立即数按本条指令独立分列。`.eh_frame` 中的完整记录按 CIE 和 FDE 分开处理。[ARM64 实现](src/structured/arm.rs)
- **原压缩流重建** 仅用于按 ZIP DEFLATE 存储的结构化条目。服务端统计每条记录中的指令选择，用 rANS 保存。客户端先读选择符，遇到字面量和常用的三字节匹配时直接写回，需要搜索时才查四字节前缀链。跨段引用直接给出距离和长度。块边界、码表、长度 258 的两种表示和填充位都精确还原。[重建规则与示例](docs/deflate-replay.md)
- **搜索与空间** 历史窗口为 32 KiB。求最长匹配时，O2 最多比较 4 个位置，O3 还可选择最多比较 64 个位置的深搜索档。索引占 416 KiB，概率表占 32 KiB，连同码表重建暂存空间一起计入每条预测记录的 512 KiB 数组预算。[匹配索引](src/deflate/predict/chain.rs) · [概率表](src/deflate/predict/entropy.rs)
- **候选选择** 服务端比较结构变换与直接 Zstd 压缩的大小。普通条目按整帧选择。大条目先在帧内逐段试压，再比较整个文件的最终帧长。结构化候选必须用客户端还原路径与原 ZIP 负载逐字节比对。未支持的格式、机器类型或校验未通过的候选保留原负载并直接用 Zstd 压成一帧。O2 的整包大小不保证对每个应用都优于 O1。

#### 怎样把指令和操作数分开

相同的指令常因跳转位置或常量不同而只有几个比特不同。O2 保留指令顺序，把部分变化的字段集中存放。客户端根据保留下来的操作码选择对应的列，不需要逐条记录位置。

```mermaid
flowchart LR
    A["B.EQ +3<br/>B.EQ −3"] --> B["保留操作码和条件<br/>清零 19 位偏移"]
    A --> C["偏移单独存放<br/>ZigZag 值为 6 和 5"]
    B --> D["按原顺序扫描操作码"]
    C --> E["恢复偏移<br/>填回第 5 至 23 位"]
    D --> E
```

- **DEX** 根据指令格式拆出条件跳转、部分常量、算术立即数和数据载荷。字符串和五种类型引用各用独立的常用编号表。没有完整类目录时，四组字段访问分别做差分，五组方法调用分别建立常用编号表。[指令列](src/structured/dex/operands.rs) · [引用列](src/structured/dex/references.rs)
- **ARM64 SO** 在分支目标与页地址处理后试压四种操作数布局。先分离条件跳转、比较跳转和测试位跳转，再逐步加入访存偏移、宽立即数和加减立即数。解码器在一次指令扫描中写回这些字段和原地址。[ARM64 操作数](src/structured/arm/operands.rs)

同一条目的各个结构候选共用原始压缩决策。服务端按包含元数据的实际帧长与客户端预算选择表示。此步骤不改变 APK 区间和 Zstd 帧的顺序。

#### 大文件怎样保持单帧流式还原

普通 DEX 或 SO 在预算内优先整帧处理。展开长度超过 12 MiB、原 DEFLATE 负载超过 8 MiB，或整帧工作缓冲超过最低预算时，服务端尝试**帧内分段**。同一个条目仍使用一个 Zstd 帧。调用线程顺序解开外层数据，工作线程可以同时重建多条记录。

```mermaid
flowchart LR
    Z["一个大 DEX 或 SO<br/>一条 Zstd 数据流"] --> R["调用线程<br/>顺序读出记录"]
    R --> A["并行重建记录 A"]
    R --> B["并行重建记录 B"]
    R --> C["并行重建记录 C"]
    A & B & C --> F["文件接口<br/>写各自的 APK 区间"]
    A & B & C --> S["流式接口<br/>按 A、B、C 顺序交付"]
```

对于采用结构化分段的条目，服务端以约 4 MiB 为目标分段。原 DEFLATE 块过大时，可以在两条完整指令之间切开。续段保留所需码表，跨段匹配直接记录长度和距离。如果边界落在一个字节中，该字节归后一段，已经确定的低位随后一段保存。每条记录能独立还原，无需缓存整个条目。文件接口按输出偏移定位写入，流式接口只在调用线程按序写出。[记录格式](src/packet/streamed.rs) · [调度实现](src/packet/records.rs)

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

逐字节还原还要求保留同一含义的不同编码。比如匹配长度 258 可以由符号 284 或 285 表示，StorePack 会记录输入使用的符号。动态 Huffman 树也会保留构造码长表时的重复指令。[字段读取与写回](src/format.rs) · [Huffman 码表](src/huffman.rs)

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

较大区间先用页对齐样本筛选候选布局，再比较完整帧的大小。未采用 O2 结构变换的大 STORED 条目按原字节顺序交给 Zstd。[候选生成](src/packet_encode.rs) · [逆排列](src/packet.rs)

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

记 `cost[i]` 为前 `i` 个区间的最小累计大小，`size` 为含帧头的实测字节数。初值 `cost[0] = 0`。每一步比较 `cost[i−1] + size(i)` 和 `cost[i−2] + size(i−1, i)`，仅当相邻区间允许合并且已试压时才考虑第二项。O1 和 O2 的大 STORED 帧以及 O2 的 DEX、SO 帧独立保存，不参与相邻合并。O3 把选中的表示转为记录，再按[外层帧的目标输出量](docs/o3.md#选择恢复粒度)分组。

### APKR 文件结构

#### 整体布局

O1～O3 的 `.apkr` 由一个文件头和一串连续的分包组成。文件头记录原 APK 的长度，客户端在写出数据前检查该长度是否超过上限。分包的排列顺序与原 APK 中对应的字节区间一致。[O4 文件布局](docs/o4.md#apkr-布局)允许内层记录重排，通过共享目录恢复原位置。

下图以 O1 的三个分包为例。从上到下依次是文件头、分包 A、分包 B 和分包 C。每个分包内部从左到右依次是帧头和一个 Zstd 帧。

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

帧头记录了压缩帧长，读完当前帧就到达下一个分包或文件末尾。O2 的独立分包也遵循相同顺序。

#### 分包类型与解码路径

客户端读取分包首字节 `mode`，自动选择解码方式。O2 可以同时包含普通帧和结构化帧。O3 的所有外层帧均为模式 72，整包与分片的判断方式相同。O4 用模式 73 标记整包，按共享目录定位各组。

```mermaid
flowchart LR
    P["APKR 中的分包"] --> R["常规分包<br/>13 字节帧头"]
    P --> S["大 STORED 分包<br/>17 字节帧头"]
    R -->|"模式 0"| A["Zstd 解帧"]
    R -->|"模式 64–67"| B["Zstd 解帧<br/>还原字节顺序"]
    R -->|"分列模式"| C["Zstd 解帧<br/>按列读取并重放 DEFLATE"]
    S -->|"模式 68"| D["按块解压 Zstd"]
    P -->|"模式 69"| E["STORED 结构逆变换"]
    P -->|"模式 70"| F["结构逆变换和原 DEFLATE 重建"]
    P -->|"模式 71"| G["并行还原 DEX 或 SO 记录"]
    P -->|"模式 72"| H["O3 顺序解 Zstd<br/>并行还原记录"]
    P -->|"模式 73"| J["O4 按组解 Brotli<br/>按目录定位写入文件"] --> O
    H --> O
    E --> O
    F --> O
    G --> O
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
| 大文件直接压缩 | 模式 `68`（`u8`）、APK 输出长度 `u64`、压缩帧长 `u64` |
| O2 直接结构变换 | 模式 `69`，与常规分包相同的三个长度字段 |
| O2 原 DEFLATE 重建 | 模式 `70`，在常规分包头后追加展开长度 `u32` 和纠错区域长度 `u32`，共 21 字节 |
| O2 帧内分段 | 模式 `71`（`u8`）、APK 输出长度 `u64`、解帧长度 `u64`、压缩帧长 `u64`，共 25 字节 |
| O3 分组压缩 | 模式 `72`（`u8`）、APK 输出长度 `u64`、内部记录总长 `u64`、压缩帧长 `u64`，共 25 字节 |
| O4 定位写入 | 模式 `73`（`u8`）、目录长度 `u32`、[共享目录](docs/o4.md#apkr-布局)，随后为独立 Brotli 流 |

模式 69 的记录体直接存放结构化区段。模式 70 在这些区段前存放 DEFLATE 纠错数据。两种模式在独立帧、帧内分段、O3 和 O4 组内共用一套[字段布局和还原规则](docs/structured-transforms.md)。

模式 72 和 73 的组解开后都是有界记录。每条记录头保存模式、输出长度和记录体长度，模式 70 还保存展开长度与纠错长度。普通头 9 字节，预测头 17 字节。记录体内不嵌套 Zstd 帧。[O3 记录布局](docs/o3.md#文件与记录布局)

模式 71 解帧后按顺序读取各条记录。记录头为模式 `u8`、输出长度 `u32`、记录体长度 `u32`、展开长度 `u32`、纠错区域长度 `u32`。记录体可选原字节（0）、直接结构变换（69）或预测重建（70），记录体内没有嵌套的 Zstd 帧。

常规分包最多还原 8 MiB APK，解帧后的列数据最多 16 MiB。大 STORED 分包只携带一个条目或其连续切片。[分包格式](src/packet.rs) · [STORED 解帧](src/stored.rs) · [帧解码](src/decode.rs)

#### 分列帧的内部布局

分列模式的编号为 `1 + distance_mode + 4 × sequence_mode + 16 × literal_bits`。距离和序列各取 0～2，字面量取 0～3，合计 36 个有效编号。对这类分包解开外层 Zstd 后，得到一张列长表和七列数据。下图按实际存放顺序排列。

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

- **每批回放最多 8 个匹配。** O1 在标签里能直接读到连续数与长度时，无需访问旁列。使用分列距离时，一次读取 8 个标签，按最高位的前缀和定位各自的低字节。最后不足 8 个的距离逐个读取。两种情况都在同一个循环中按原顺序写码。[字段还原](src/tokens.rs) · [匹配回放](src/deflate.rs)
- **复用长度码。** O1 和 O2 都把长度码、附加位和总位数放进一个 32 位表项。固定树复用长度表，动态树在块内匹配数达到 257 时建表，小块按需计算。长度 258 的两种写法仍分开处理。对已校验的距离，用前导零计数、移位和掩码计算距离符号和附加位，再从当前块的 Huffman 表取码字。[长度表](src/deflate.rs)
- **按码长写位。** 输出区间至少还有 8 字节时，累加器最多保留 7 位。单个字面量最多 15 位，单独的匹配最多 48 位，都能直接放进一个 64 位整数。合写字面量和匹配时最多 63 位，仍需处理跨字情况。到达片段尾部时只写有效字节。[位写入器](src/bytes.rs)

### 客户端如何并行和流式还原

O4 支持从本地文件或网络流读取，只能写入可定位文件。以下文件与顺序流两种路径均可用于 O1～O3。输入和输出都是本地文件时，使用 `restoreFile`。从网络流读取或向安装会话写入时，使用 `restore`。包内是否包含大 STORED 条目不影响这个选择。O1 与 O2 的普通分包按帧并行。O2 的大条目结构帧（模式 71）和 O3 的分组帧（模式 72）都支持帧内并行。以下以普通分包为例。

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

AAR 的 `restore(input, output)` 同步还原首包，随后由工作线程并行解码普通分包，调用线程按 APK 顺序写出。每帧解完就释放临时缓冲，等待写出的帧只占用输出缓冲。只要预算和并发名额允许，就能继续读入下一帧。遇到大 STORED 帧时，先写完前面的分包，再用两个 128 KiB 缓冲区逐块读写这一帧。遇到模式 71 时，先交付前面的分包。模式 71 和 72 都在每帧开头同步写出首条记录，再并行重建余下记录，按序交付完本帧后继续读取下一帧。[顺序流调度](src/packet.rs) · [帧内调度](src/packet/records.rs)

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
| O2 模式 69 | 解帧长度 + `max(压缩帧长, 输出长度 + 512 KiB)` |
| O2 模式 70 | 取解帧、逆变换、重建三个阶段中的最大占用，最多 25 MiB |
| O2 模式 71 | 一个活动窗口（最多 8 MiB）和 1 MiB 解码开销，加上全部在途记录的工作区，每条最多 16 MiB |
| O3 模式 72 | 一个活动窗口（最多 32 MiB）和 1 MiB 解码开销，加上全部在途记录的工作区，每条最多 25 MiB |
| O4 模式 73 | 共享目录 2 MiB，每组固定预留 19 MiB 给解码器和输入缓冲，25 MiB 给记录。详见[调度与预算](docs/o4.md#调度与预算) |

模式 70 在逆变换完成后只保留展开内容和纠错数据，随后释放完整解帧缓冲，再申请 APK 输出缓冲。记压缩帧长为 `Z`、解帧长度为 `P`、展开长度为 `D`、纠错区域长度为 `C`、输出长度为 `A`。预留量为 `max(P + Z, P + D + max(C, 512 KiB), D + C + A + 512 KiB)`。

O1～O3 的在途分包数最多为 `min(2 × 工作线程数, 16)`。即使还有空闲线程，调度器也要等剩余预算足够才会提交下一帧。例如文件接口有 40 MiB 预算，三个在途分包各预留 12 MiB，下一个分包需要 8 MiB。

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

**默认自动预算为 O1 40 MiB、O2 100 MiB、O3 133 MiB、O4 178 MiB。** O4 单独按组调度，46 MiB 足以逐组还原，178 MiB 可容纳四组完整工作区。O1～O3 的文件和流式接口从 40 MiB 开始，读到首个 O2 结构化帧（模式 69～71）时提高到 100 MiB，读到 O3 分组帧（模式 72）时使用 133 MiB。无需预扫描，按需分配。

通过 CLI 的 `--buffer-mib`、Android 的 `setBufferBudgetMiB` 或 Rust 的 `Codec::with_stream_budget` 显式指定后，整个还原过程都使用指定值。允许设置的最小值为 25 MiB。O3 的最低需求因包而异。预算不足以容纳解码器和一条记录时返回错误。按最大窗口和单条记录上界计算，58 MiB 能满足 O3 的逐条调度需求。O4 对每个并发组独立预留完整工作区，1～4 组并发依次需要 46、90、134、178 MiB。

O1 普通分包最多需要 16 MiB 指令缓冲和 8.03125 MiB 压缩数据缓冲，向上取整为 25 MiB。O2 的大条目结构帧按最坏情况计算，逐条执行需要 `8 + 1 + 16 = 25 MiB`，同时处理四条记录需要 `8 + 1 + 4 × 16 = 73 MiB`。等待顺序交付的输出和其他在途分包也占用同一份预算。并发度取决于分包大小和完成顺序。进程 RSS 还包括线程栈、分配器和 Zstd 上下文。大 STORED 帧的窗口可达 128 MiB。还原无需辅助临时文件，落盘时须为最终 APK 预留空间。

### 按包估算并发所需的预算

服务端可用 [apkr_budget.py](scripts/apkr_budget.py) 估算还原预算。普通分包只读取帧头和窗口信息。遇到模式 71 或 72 时，脚本流式解开该帧读取记录头，无需重建 APK。O4 仅读取共享目录，可直接分析 `index.apkr`，也可分析完整归档。脚本支持 Python 3.9 及以上版本。解析帧内记录或 O4 目录需要 Python 3.14 的 `compression.zstd` 或 `zstandard` 模块。

```sh
python3 scripts/apkr_budget.py app.apkr --threads 4
python3 scripts/apkr_budget.py ./packages --threads 4 --csv > budgets.csv
```

- `minimum_budget_mib` 是足以逐条执行的最低调度预算。
- `worker_budget_mib` 按最不利的帧完成顺序估算。当未完成任务少于指定线程数、队列有空位且下一帧可并行时，这个预算足以继续提交任务。
- `queue_budget_mib` 为填满整个调度队列预留空间，包括还未执行的任务。队列最多容纳 `min(2 × 线程数, 16)` 个任务。文件接口并行还原帧内记录时，会给外层解码器保留一个名额。

O4 只输出 `file` 行，`frames` 是分组数，`grouped_records` 是记录数。O4 没有等待顺序交付的队列，两个并发预算相同。

文件接口允许非相邻任务同时在途。流式接口按序写出，先解完的任务会保留输出缓冲。流式接口同步处理首个普通分包、大 STORED 帧，以及模式 71 和 72 每帧的第一条记录。上述估算只覆盖分包调度，无法预测进程峰值内存或最快还原时间。商店可用默认值作为实测起点。

## 验证用例

| 用例 | 检查内容 |
| --- | --- |
| [原签名包和免压缩模拟包](benchmarks/android/cases.csv) | 用 O1、O2、O3 和 Zstd 分别还原，逐字节比对各自的输入 APK |
| [整包与分段](android/tests/StorePackTest.java) | 覆盖文件还原、顺序流、分段定位写入和失败重试，核对重组后的完整 APK |
| [O1～O4 冒烟测试](scripts/smoke.py) | 构造 STORED 与 DEFLATE 两类 DEX 和 ARM64 SO，验证结构化路径、分片清单及还原内容 |
| [74 个公开 DEFLATE 正例](tests/deflate/README.md) | 每个样本验证 O1 的 36 种列布局和两种预测器的重建，逐字节对照压缩数据，包括填充位 |
| [基准结果复算](benchmarks/android/README.md) | 核对 O1～O4 的输入和包体数据，复算 O1～O3 各自与 Zstd JNI 交错测试的真机耗时 |

[应用验证程序](benchmarks/android/verify_apps.py) · [DEFLATE 验证程序](tests/deflate/verify.py) · [基准报告生成器](benchmarks/android/report.py)

## 商店接入

服务端用 CLI 将已签名的 APK 打包成 `.apkr`，可直接发布到 CDN，也可以先用 `split` 生成分片。**四种模式都能还原到本地文件。** O1～O3 还能顺序写入安装会话。O4 分片通过同一份目录定位写入。

| Java 接口 | 适用场景 | 数据流向 |
| --- | --- | --- |
| `long restoreFile(File source, File target)` | 厂商极速安装，安装器能直接使用本地 APK 路径 | 已下载的 `.apkr` → 新的 `.apk` 文件 |
| `long restoreToFile(InputStream source, File target)` | O1～O4 边下载边还原到新文件 | 单条网络响应流 → 新的 `.apk` 文件 |
| `O4Session openFileRestore(File index, File workingApk)` | [O4 分组下载、并发写入与恢复](android/README.md#o4-分组下载与恢复) | 共享目录和分组响应流 → 工作文件 |
| `long restore(InputStream source, OutputStream target)` | O1～O3 使用 Android 安装会话，或需要边下载边还原 | 本地文件流或网络响应流 → 顺序写入目标流 |
| `long restoreSegment(InputStream input, OutputStream output)` | O1～O3 各分片顺序到达 | 单片输入流 → 共用输出流 |
| `long restoreSegment(InputStream input, File target, long apkOffset)` | O1～O3 多路下载，边下载边还原 | 单片输入流 → 工作文件指定区间 |
| `long restoreFileSegment(File source, File target, long apkOffset)` | 分片已落盘，支持独立重试 | 单片 APKR 文件 → 工作文件指定区间 |

三个 `Segment` 接口适用于 O1～O3 的独立分片。对于 O1～O3，即使 `.apkr` 已经下载到本地，也可以用 `restore` 直接写入 `PackageInstaller.Session`，省去先生成一份 APK 再复制到会话目录的步骤。

### 引入 AAR 并配置还原任务

将[预览版 AAR](android/demo/libs/storepack-android-0.11.0-preview.1.aar) 放入应用模块的 `libs/` 目录。该 AAR 支持 O1～O4，包含两种 ARM 架构的 JNI 库。[Android 接入与构建](android/README.md)

```kotlin
dependencies {
    implementation(files("libs/storepack-android-0.11.0-preview.1.aar"))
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
        .setMaxApkBytes(expectedApkBytes) // 允许输出的最大 APK 字节数
        .build();
```

不调用 `setBufferBudgetMiB` 时，SDK 自动选择分包预算。O1 为 40 MiB，O2 为 100 MiB，O3 为 133 MiB，O4 为 178 MiB。若需固定更低的预算，请先按包[估算最低需求](#按包估算并发所需的预算)。

所有接口都是**同步阻塞调用**，请在工作线程执行。成功时返回本次实际写出的 APK 字节数。输出上限仅限制最大值，调用方仍需核对返回值。输入损坏、超出限制或读写出错时会抛出 `IOException`。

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

### 3. 分段还原

**O2 和 O3 推荐使用 `restoreSegment(InputStream, File, long)` 边下载边还原。** 服务端用 [`split`](#服务端分片下载) 生成分片和 `manifest.json`。下载器收到分片的 HTTP 响应头并确认响应有效后，即可将响应流交给 SDK。无需等整片下载完，也无需将 `.apkr` 分片先写到磁盘。

**初始化一次。** 下载器从可信清单读取整包和分片信息，检查各片的 `apkOffset` 和 `apkLength` 连续、无重叠，合计恰好覆盖整包。新建下载任务时，在应用私有目录中创建工作文件并设置为原 APK 的长度。

```java
File workingApk = File.createTempFile("storepack-", ".apk.tmp", taskDir);
try (java.io.RandomAccessFile file = new java.io.RandomAccessFile(workingApk, "rw")) {
    file.setLength(manifest.apkLength);
}
```

**每个分片在工作线程执行。** `responseBody` 是 `part.file` 对应的 HTTP 响应流，从分片首字节开始，在该片末尾返回 EOF。`part.apkOffset` 是还原后的 APK 写入位置，`part.apkLength` 是本次允许写入的最大字节数。

```java
StorePack partSdk = new StorePack.Builder()
        .setThreads(2)
        .setMaxApkBytes(part.apkLength)
        .build();

try (InputStream input = responseBody) {
    long written = partSdk.restoreSegment(input, workingApk, part.apkOffset);
    if (written != part.apkLength) throw new IOException("Incomplete part");
}
```

同一份清单中互不重叠的分片可以并发下载、乱序完成。不同版本使用独立的工作文件。每次调用都有独立的线程池和分包预算，下载器应限制同时还原的分片数。仅在调用成功、长度吻合且校验通过后标记该片完成。文件已预设长度，**所有分片完成且整包校验通过后**才能交付安装。

#### 断网后如何续传

**网络从缓存末尾续传，重新调用 SDK 时从当前分片开头解码。** 下载器可以把每片新收到的压缩字节同时写入本地缓存并交给 SDK。进程重启后，保留原工作文件，跳过已完成并校验的分片。

例如，某个独立的 APKR 分片共 64 MiB，已缓存前 24 MiB。下载器确认仍是同一份分片后，用 HTTP Range 请求剩下的 **40 MiB**。用 `SequenceInputStream` 先读本地 24 MiB，再读网络响应。只把新收到的字节追加到缓存，SDK 就能边下载边还原。

```java
// cachedPrefix 只读本次开始时已有的前缀，networkTail 只提供校验过范围的后缀。
try (InputStream fullPart = new java.io.SequenceInputStream(cachedPrefix, networkTail)) {
    long written = partSdk.restoreSegment(fullPart, workingApk, part.apkOffset);
    if (written != part.apkLength) throw new IOException("Incomplete part");
}
```

重试前先等待同一分片的还原任务退出。写入仍从清单中的 `part.apkOffset` 开始，覆盖该片已写入的字节，**不能加上已下载的 24 MiB**。若下载器能在同一次 `read()` 内重连并继续提供连续字节，SDK 可以接着解码，无需重放前缀。

[缓存续传时序图和异常处理](android/README.md#断网后复用本地缓存) · [完整 Java 示例](android/examples/ResumePart.java)

#### 其他分片输出方式

**顺序写入安装会话。** 如果直接写入 `PackageInstaller.Session`，按 `index` 依次调用以下重载，保持 `sessionOutput` 打开，全部写完后再关闭并提交。失败时放弃未提交的会话。

```java
long n = partSdk.restoreSegment(partInput, sessionOutput);
if (n != part.apkLength) throw new IOException("Incomplete part");
```

**还原已落盘分片。** 如果下载器已经保存了完整分片，使用文件接口写入同一工作文件。

```java
long n = partSdk.restoreFileSegment(partFile, workingApk, part.apkOffset);
if (n != part.apkLength) throw new IOException("Incomplete part");
```

两个定位写入接口都直接使用已有工作文件，SDK 不更改文件长度，也不新建临时文件。[分段接入与重试](android/README.md#分段还原)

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
