# Android SDK 真机基准

StorePack APK 0.10.0 的包体测试覆盖 **100 款应用**。3 台 Android 手机各测试 **100 款应用**，共完成 **27,000 次热读还原**，全部通过逐字节比对。

[逐应用包体](sizes.md) · [REDMI K80 Ultra](redmi.md) · [vivo S15 Pro](vivo.md) · [一加 6T](oneplus.md) · [测试配置](run.json)

## 下载大小

| 分发方式 | 原签名包 | 较 Zstd 19 节省 | 免压缩模拟包 | 较 Zstd 19 节省 |
| --- | ---: | ---: | ---: | ---: |
| 原始 APK | 15.80 GiB | — | 33.27 GiB | — |
| 直接 Zstd 19 | 14.76 GiB | — | 12.95 GiB | — |
| O1 | 13.49 GiB | 8.55% | 12.80 GiB | 1.15% |
| O2 | 12.14 GiB | 17.74% | 11.35 GiB | 12.36% |
| O3 | 11.44 GiB | 22.48% | 10.91 GiB | 15.79% |

每款应用选用同一版本的一个 base APK，不包含额外的 split APK、网络协议开销、分片清单或应用内下载的资源。节省率为 1 减去分发总字节数与直接 Zstd 总字节数之比。

- **原签名包**保留原始 ZIP 布局、条目压缩方式和 APK 签名。
- **免压缩模拟包**由 [store_code.py](store_code.py) 展开采用 DEFLATE 的 DEX 和 SO，改为 ZIP STORED，保留其他条目的负载和顺序，更新 ZIP 头与目录偏移。模拟包未重新签名或对齐，只用于测量包体和还原性能，不能直接安装。

基线直接用 Zstd 1.5.7 级别 19 压缩整个 APK。O1 和 O2 使用级别 19，O3 使用级别 22，按约 128 MiB 的 APK 输出划分外层帧。记录 APKR 整包字节数，包含还原所需的元数据。

## 真机热读

| 设备 | 型号 | 处理器 | Android |
| --- | ---: | ---: | ---: |
| REDMI K80 Ultra | 25060RK16C | MT6991 | 17 |
| vivo S15 Pro | V2207A | 天玑 8100 | 14 |
| 一加 6T | ONEPLUS A6010 | 骁龙 845 | 10 |

计时覆盖[包体表](sizes.md)中的全部应用。

每台设备测试 100 款应用。原签名包测试 O1、O2、O3，免压缩模拟包测试 O2、O3。每种组合测 6 轮，每轮交错执行 Zstd JNI、文件还原和流式还原。先取各应用的中位耗时，再按累计 APK 字节数折算为**每 100 MiB 的毫秒数**。各档的 Zstd JNI 数据来自各自的同组对照，差值为 StorePack 减去 Zstd JNI。

#### 原签名包

| 档位 | 设备 | Zstd JNI | 文件还原 | 文件差值 | 流式还原 | 流式差值 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| O1 | REDMI K80 Ultra | 121.1 | 203.3 | +82.2 | 220.9 | +99.8 |
| O1 | vivo S15 Pro | 180.5 | 319.8 | +139.3 | 355.4 | +174.9 |
| O1 | 一加 6T | 249.2 | 409.7 | +160.5 | 446.4 | +197.2 |
| O2 | REDMI K80 Ultra | 121.0 | 737.2 | +616.3 | 1331.0 | +1210.0 |
| O2 | vivo S15 Pro | 180.4 | 1147.3 | +966.8 | 1915.4 | +1735.0 |
| O2 | 一加 6T | 248.8 | 1346.0 | +1097.2 | 2394.0 | +2145.2 |
| O3 | REDMI K80 Ultra | 121.2 | 859.4 | +738.2 | 1388.5 | +1267.3 |
| O3 | vivo S15 Pro | 181.1 | 1342.4 | +1161.2 | 1959.5 | +1778.3 |
| O3 | 一加 6T | 249.5 | 1539.1 | +1289.6 | 2463.2 | +2213.7 |

#### DEX/SO 免压缩模拟包

DEX 和 SO 均采用 ZIP STORED 时，优先推荐 O3。O2 和 O3 都省去了重建这些条目 DEFLATE 流的工作，O3 还可以跨条目压缩重复内容。仅 DEX 免压缩、SO 仍用 DEFLATE 时，建议用实际签名包单独测试。

| 档位 | 设备 | Zstd JNI | 文件还原 | 文件差值 | 流式还原 | 流式差值 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| O2 | REDMI K80 Ultra | 267.8 | 141.5 | -126.4 | 258.8 | -9.0 |
| O2 | vivo S15 Pro | 392.3 | 230.7 | -161.6 | 374.2 | -18.1 |
| O2 | 一加 6T | 454.8 | 287.9 | -166.9 | 538.6 | +83.8 |
| O3 | REDMI K80 Ultra | 267.7 | 206.3 | -61.4 | 309.2 | +41.5 |
| O3 | vivo S15 Pro | 391.5 | 315.3 | -76.2 | 436.4 | +44.9 |
| O3 | 一加 6T | 453.2 | 375.3 | -77.9 | 590.4 | +137.2 |

## 测试方法

手机运行 [Android Demo 的还原代码](../../android/demo/src/main/java/io/github/zzjzzj1/storepack/demo/Benchmark.java)。[测试入口](BenchDriver.java) 通过 `app_process64` 为每次测量启动独立的 ART 进程。实测架构为 `arm64-v8a`，StorePack 使用随 Demo 提供的 AAR，基线使用 [zstd-jni](https://github.com/luben/zstd-jni) 1.5.7-12。

| 还原路径 | 接口与参数 |
| --- | --- |
| Zstd JNI | 单线程 `ZstdInputStreamNoFinalizer`，128 KiB 读写缓冲，写到文件 |
| StorePack 文件 | `restoreFile(source, target)`，4 线程，自动预算 |
| StorePack 流式 | `restore(input, output)`，4 线程，文件输入流与文件输出流 |

1. 将输入放在设备本地。计时前读入所有输入页，使用 `mincore` 确认全部驻留。热读只指输入缓存，不额外执行一次还原来预热解码器。
2. 对同一设备、应用、输入和档位，6 轮覆盖三条路径的全部 6 种排列。每轮都测独立的 Zstd JNI 对照。检查温控状态、电池温度、在线 CPU 和可用核心。
3. 用 `System.nanoTime()` 测量一次还原调用，包含该路径内的文件打开、解码、输出写入和关闭。不计进程启动、输入导入、页缓存准备、结果校验、强制刷盘或系统安装。
4. 在设备上比较输出长度和每个字节。记录每次耗时与进程 CPU 时间。CPU 时间按进程累计所有线程，其采样区间还覆盖紧邻调用的文件检查。

```text
每 100 MiB 还原耗时 = 100 × 各应用耗时中位数之和 / 各输入 APK 的 MiB 数之和
文件差值 = 文件还原耗时 − 同组 Zstd JNI 耗时
流式差值 = 流式还原耗时 − 同组 Zstd JNI 耗时
```

## 数据和验证

| 文件 | 内容 |
| --- | --- |
| [cases.csv](cases.csv) | 应用版本、两种输入和四种分发方式的字节数、摘要及校验状态 |
| [trials.csv](trials.csv) | 每次实测的顺序、耗时和进程 CPU 时间（纳秒）、页驻留、温控与比对结果 |
| [results.csv](results.csv) | 每款应用 6 次热读的中位耗时和进程 CPU 时间（毫秒） |
| [per-100mib.csv](per-100mib.csv) | 每 100 MiB 的耗时、进程 CPU 时间及对应样本总字节数 |
| [run.json](run.json) | 硬件、SDK、测试工具、输入清单和原始记录的摘要 |

在仓库根目录执行以下命令可复算表格，并检查配对样本、6 种顺序、页驻留、输入输出长度、SDK 摘要和计时区间。复算无需手机或 APK。

```sh
python3 benchmarks/android/report.py --check
```

若已持有对应版本的 APK，可按 `<目录>/<包名>/base.apk` 放置输入。以下命令从原签名包生成 O2 并核对记录的字节数与 SHA-256，然后分别从文件和管道还原。

```sh
cargo build --release --locked --bin storepack-apk
python3 benchmarks/android/verify_apps.py ./samples --variant original --mode o2 --repack
```

对照设备端执行顺序可查看 [run-app.sh](run-app.sh) 和 [round.sh](round.sh)。输入准备、读页采样和逐字节比对见 [sync_inputs.c](sync_inputs.c)、[trialclock.c](trialclock.c) 和 [compare.c](compare.c)。
