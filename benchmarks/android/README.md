# Android SDK 双机基准

[双机汇总](../../README.md#真机基准) · [下载量](sizes.md) · [REDMI K80 Ultra](redmi.md) · [一加 6T](oneplus.md) · [结果 CSV](results.csv) · [逐轮数据](trials.csv)

我们在两台 Android 手机上测试了 **100 款主流应用**。每款应用选取一个版本的签名 base APK，分别制作一个 Zstd 文件和一个 APKR 文件。两台设备使用相同的输入。下载量按每款应用分发一次统计，不含拆分包和应用内下载的资源。

每台设备完成 3,600 次还原。三种方法的输出均在手机上与原 APK 逐字节比较，**7,200 次全部一致**。

| 性能档位 | 机型 | 处理器 | 系统 | ABI |
| --- | --- | --- | --- | --- |
| 高端机 | REDMI K80 Ultra | MT6991 | Android 17 | arm64-v8a |
| 低端机 | 一加 6T | 骁龙 845（SDM845） | Android 10 | arm64-v8a |

档位按本次还原任务的实测处理能力划分，结果仅代表这两台设备。

## 对比方法

| 方法 | 输入 | 客户端入口 | 输出 |
| --- | --- | --- | --- |
| Zstd JNI 1.5.7-12 | 整个 APK 直接压缩为单帧 Zstd | `ZstdInputStreamNoFinalizer`，单线程解码 | 通过 128 KiB 数组顺序写入文件 |
| StorePack 文件 | APKR | `restoreFile(File, File)` | 并行写入新 APK 的目标偏移，成功后发布文件 |
| StorePack 流式 | 同一份 APKR | `restore(InputStream, OutputStream)` | 从本地文件流读取，按 APK 原始顺序写入文件流 |

服务端使用 Zstd 1.5.7，压缩级别为 19。直接 Zstd 使用单帧、8 MiB 窗口和内容校验。StorePack 启用大 STORED 条目分块。两个 StorePack 接口均使用正式发布的 [Android 0.7.1 AAR](../../android/demo/libs/storepack-android-0.7.1.aar)，配置 4 个工作线程、40 MiB 在途分包预算。

## 计时和校验

每次还原都在手机上的独立 64 位 ART 进程内执行。[测试驱动](BenchDriver.java) 调用 Demo 的 [Benchmark.run()](../../android/demo/src/main/java/io/github/zzjzzj1/storepack/demo/Benchmark.java)，直接记录 `runOnce()` 返回的耗时。每个进程只测一种方法，输出写入手机本地文件。

- **顺序**　每款应用冷读和热读各测 6 轮。每轮交错运行三种方法，同一缓存状态下六种排列各用一次。每种方法各有两次排第一、第二和第三。冷读与热读交替先测。
- **缓存**　识别输入格式后，在计时前准备目标文件的页缓存。冷读回收目标文件的缓存页，热读预读整个文件。使用 `mincore` 检查所有输入页，冷读要求驻留页为零，热读要求全部驻留。两台设备的页大小均为 4 KiB。该条件只描述文件页缓存。
- **耗时**　计时从调用还原方法或打开文件开始，至还原完成且文件关闭。包含首次调用时的原生库加载，不含进程启动、输入传输、缓存准备、强制刷盘、结果校验和系统安装。
- **正确性**　每台设备核对全部 300 份输入文件的 SHA-256。每次还原后先检查输出长度，再在独立进程中逐字节比对完整 APK。
- **峰值 RSS**　通过 `getrusage(RUSAGE_SELF)` 读取整个进程的常驻内存峰值。包括 ART、Java 堆、原生库、线程栈和缓冲区。40 MiB 预算只适用于 StorePack 的在途分包缓冲。

## 如何读表

逐应用耗时取同一设备、应用、方法和缓存状态下 6 次实测的中位数。双机汇总按原 APK 大小折算，耗时和节省比例均在四舍五入前计算。

```text
下载节省率       = (Σ Zstd 字节数 − Σ APKR 字节数) / Σ Zstd 字节数
每 100 MiB 耗时 = 100 × Σ 各应用还原耗时中位数 / Σ 原 APK 大小（MiB）
额外耗时         = StorePack 耗时 − Zstd JNI 耗时
串行总用时       = 下载大小 / 下载速度 + 冷读还原耗时
```

下载与还原的总用时是固定网速下的估算。实测输入和输出均为本地文件，未测量网络与还原重叠、安装会话写入或系统安装耗时。

## 数据与实现

| 文件 | 内容 |
| --- | --- |
| [cases.csv](cases.csv) | 包名、版本、ZIP 负载、三份输入的字节数和 SHA-256 |
| [run.json](run.json) | 设备、工具、参数及实测程序和数据的摘要 |
| [results.csv](results.csv) | 400 行逐应用汇总，包含包体、耗时中位数、相对 Zstd 的额外耗时和峰值 RSS |
| [trials.csv](trials.csv) | 7,200 次测量的执行顺序、输入页驻留数、还原耗时、进程 CPU 总时间和峰值 RSS |
| [report.py](report.py) | 校验原始数据、复算汇总并生成结果表 |

逐轮数据中的 `restore_ns` 是还原耗时。`process_cpu_ns` 是计时前后两次进程 CPU 时钟读数之差，累计所有线程，采样范围还包含紧邻还原的文件检查。两者单位均为纳秒。`peak_rss_kib` 的单位为 KiB。

[交错顺序](run-app.sh) · [单组执行](round.sh) · [缓存与资源采样](trialclock.c) · [输入刷盘](sync_inputs.c) · [逐字节校验](compare.c)
