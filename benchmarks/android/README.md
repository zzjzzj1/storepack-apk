# Android SDK 真机基准

**100 款应用**各使用两份输入，比较直接 Zstd 19 与 O1～O4 的下载量。其中 **20 款**在三台 Android 手机上测量 O1～O3 的整包还原耗时。SDK 0.10.0 共 5,400 次有效还原，每次输出均与输入逐字节一致。O4 暂无真机耗时数据。

[逐应用包体](sizes.md) · [REDMI K80 Ultra](redmi.md) · [vivo S15 Pro](vivo.md) · [一加 6T](oneplus.md) · [测试配置](run.json)

## 下载大小

| 分发方式 | 原签名包 | 较 Zstd 19 节省 | 免压缩模拟包 | 较 Zstd 19 节省 |
| --- | ---: | ---: | ---: | ---: |
| 原始 APK | 15.80 GiB | — | 33.27 GiB | — |
| 直接 Zstd 19 | 14.76 GiB | — | 12.95 GiB | — |
| O1 | 13.49 GiB | 8.55% | 12.80 GiB | 1.15% |
| O2 | 12.14 GiB | 17.74% | 11.35 GiB | 12.36% |
| O3 | 11.44 GiB | 22.48% | 10.91 GiB | 15.79% |
| O4 | 10.96 GiB | 25.71% | 10.36 GiB | 20.01% |

每款应用选用同一版本的一个 base APK，不包含额外的 split APK、网络协议开销、分片清单或应用内下载的资源。节省率为 1 减去分发总字节数与直接 Zstd 总字节数之比。

- **原签名包**保留原始 ZIP 布局、条目压缩方式和 APK 签名。
- **免压缩模拟包**由 [store_code.py](store_code.py) 展开采用 DEFLATE 的 DEX 和 SO，改为 ZIP STORED，保留其他条目的负载和顺序，更新 ZIP 头与目录偏移。模拟包未重新签名或对齐，只用于测量包体和还原性能，不能直接安装。

基线直接用 Zstd 1.5.7 级别 19 压缩整个 APK。O1 和 O2 使用级别 19，O3 使用级别 22，按约 128 MiB 的 APK 输出划分外层帧。记录 APKR 整包字节数，包含还原所需的元数据。

[O4](../../docs/o4.md) 使用 Brotli 1.2.1 质量 11，分组目标为 56 MiB 的变换后记录。服务端比较原序和重排两种布局的整包长度，保留更小的一份。按输入 APK 的 SHA-256 与对照组配对。两个输入组均逐字节还原验证。

## 真机热读

| 设备 | 型号 | 处理器 | Android |
| --- | ---: | ---: | ---: |
| REDMI K80 Ultra | 25060RK16C | MT6991 | 17 |
| vivo S15 Pro | V2207A | 天玑 8100 | 14 |
| 一加 6T | ONEPLUS A6010 | 骁龙 845 | 10 |

计时样本为抖音、微信、美团、WPS Office、支付宝、拼多多、小红书、UC浏览器、中国建设银行、个人所得税、淘宝、京东、快手、哔哩哔哩、百度、高德地图、DeepSeek、企业微信、铁路12306、中国移动。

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

## 测试方法

手机运行 [SDK 0.10.0 Demo 的还原代码](https://github.com/zzjzzj1/storepack-apk/blob/v0.10.0/android/demo/src/main/java/io/github/zzjzzj1/storepack/demo/Benchmark.java)。[测试入口](BenchDriver.java) 通过 `app_process64` 为每次测量启动独立的 ART 进程。实测架构为 `arm64-v8a`，StorePack 使用该版本 Demo 随附的 AAR，基线使用 [zstd-jni](https://github.com/luben/zstd-jni) 1.5.7-12。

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
| [o4.csv](o4.csv) · [o4.json](o4.json) | O4 包体、布局、逐字节校验状态、构建参数与预览 AAR 摘要 |
| [trials.csv](trials.csv) | 每次实测的顺序、耗时和进程 CPU 时间（纳秒）、页驻留、温控与比对结果 |
| [results.csv](results.csv) | 每款应用 6 次热读的中位耗时和进程 CPU 时间（毫秒） |
| [per-100mib.csv](per-100mib.csv) | 每 100 MiB 的耗时、进程 CPU 时间及对应样本总字节数 |
| [run.json](run.json) | 硬件、SDK、测试工具、输入清单和原始记录的摘要 |

在仓库根目录执行以下命令可复算表格，并检查配对样本、6 种顺序、页驻留、输入输出长度、SDK 摘要和计时区间。复算无需手机或 APK。请保留实测 SDK 的 Git 标签。浅克隆可先执行 `git fetch origin tag v0.10.0`。

```sh
python3 benchmarks/android/report.py --check
```

若已持有对应版本的 APK，可按 `<目录>/<包名>/base.apk` 放置输入。以下命令从原签名包生成 O4 并核对记录的字节数与 SHA-256，然后分别从文件和管道还原。

```sh
cargo build --release --locked --bin storepack-apk
python3 benchmarks/android/verify_apps.py ./samples --variant original --mode o4 --repack
```

对照设备端执行顺序可查看 [run-app.sh](run-app.sh) 和 [round.sh](round.sh)。输入准备、读页采样和逐字节比对见 [sync_inputs.c](sync_inputs.c)、[trialclock.c](trialclock.c) 和 [compare.c](compare.c)。
