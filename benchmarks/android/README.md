# Android SDK 真机基准

[汇总](../../README.md#真机基准) · [下载大小](sizes.md) · [O3 包体](o3/sizes.csv) · [O1 计时](o1/results.csv) · [O2 计时](results.csv)

在 REDMI K80 Ultra、vivo S15 Pro 和一加 6T 上测试同一批 **100 款主流应用**。O1、O2 各自与直接 Zstd 19 交错测试。本文的时间差均使用同一台设备、同一输入、同一缓存状态和同一计时组的 Zstd JNI 作为基准。

下表按实测还原性能分为高、中、低三档。链接指向每台设备的 100 款逐应用结果，包括冷读和热读。

| 性能档 | 设备 | O1 原签名包 | O2 原签名包 | O2 免压缩模拟包 | O3 两组还原耗时 |
| --- | --- | --- | --- | --- | --- |
| 高 | REDMI K80 Ultra | [SDK 0.7.1](o1/redmi.md) | [SDK 0.8.0](redmi.md#original-cold) | [SDK 0.8.0](redmi.md#stored-cold) | 待补充 |
| 中 | vivo S15 Pro | [SDK 0.8.0](o1/vivo.md) | [SDK 0.8.0](vivo.md#original-cold) | [SDK 0.8.0](vivo.md#stored-cold) | 待补充 |
| 低 | 一加 6T | [SDK 0.7.1](o1/oneplus.md) | [SDK 0.8.0](oneplus.md#original-cold) | [SDK 0.8.0](oneplus.md#stored-cold) | 待补充 |

每组在三台手机上各有 3,600 次计时，三组合计 **32,400 次**。[O1 测试配置](o1/run.json)与 [O2 测试配置](run.json)记录各设备使用的 SDK 版本、输入和测量参数。

O1 的[输入清单](o1/cases.csv)与[两组输入清单](cases.csv)中原签名 APK、Zstd 和 O1 产物的大小及 SHA-256 逐一相符。O1 免压缩模拟包只展示下载量。

| 设备 | 型号 | 处理器 | 系统 | 运行环境 |
| --- | --- | --- | --- | --- |
| REDMI K80 Ultra | 25060RK16C | MT6991 | Android 17 | 64 位 ART |
| [vivo S15 Pro](https://www.vivo.com.cn/vivo/param/s15pro) | V2207A | 天玑 8100 | Android 14 | 64 位 ART |
| [一加 6T](https://www.oneplus.com/global/6t/specs) | ONEPLUS A6010 | 骁龙 845 | Android 10 | 64 位 ART |

### 两种输入如何配对

- **原签名包**（`original`）使用开发者提供的 base APK。原本采用 DEFLATE 的代码条目和已经采用 STORED 的代码条目均保持原状。
- **免压缩模拟包**（`stored`）将所有后缀为 `.dex` 或 `.so` 的 DEFLATE 条目展开，改用 ZIP STORED。保留条目顺序、其他条目的原始负载和间隙，更新必要的 ZIP 头、数据描述符和目录偏移。模拟包没有重新签名或对齐，不能作为可安装样本。生成逻辑见 [store_code.py](store_code.py)。
- 对两种输入分别制作 O1、O2、O3 和直接 Zstd 19 压缩包。每次还原都与**产生该压缩包的输入文件**逐字节比较。两种输入的输出大小不同，因此只在组内计算下载降幅和相对耗时。

下载量按每个 base APK 分发一次统计，不包含额外的 split APK、网络协议开销、下载分片清单和应用内资源。

## 包体大小

[逐应用下载量](sizes.md)按完整文件的实际字节数统计。直接 Zstd 和各打包模式使用同一份输入，按默认配置比较。

| 方式 | Zstd 级别 | 窗口上限 | 组织方式 |
| --- | ---: | ---: | --- |
| 直接 Zstd | 19 | 8 MiB | 包含内容校验的单帧 |
| O1、O2 | 19 | 8 MiB | 独立压缩各帧，`--chunk-stored true` |
| [O3](../../docs/o3.md) | 22 | 32 MiB | 以 128 MiB 的 APK 输出量为目标分组，每组独立压缩 |

服务端均使用 Zstd 1.5.7。O3 的包体差异同时受压缩级别、分组和预测器选择影响。O3 使用 Mac 上的 Release CLI 制作两组共 200 份 APKR。打包时先通过流式路径逐字节校验，随后用文件接口还原，以 `cmp` 对照对应输入。O3 的校验单独统计，未计入下方 Android 真机次数。[本地验证工具](verify_apps.py)支持 `--mode o3`，原签名包与免压缩模拟包分别使用 `--variant original` 和 `--variant stored`。

## O1、O2 真机测量方法

O1 和 O2 使用上表中的默认参数。Android 侧各自对照 [zstd-jni](https://github.com/luben/zstd-jni) 1.5.7-12。

| 对照项 | 客户端调用 | 输出 |
| --- | --- | --- |
| Zstd JNI | `ZstdInputStreamNoFinalizer` 单线程解码，用 128 KiB 数组传输 | 顺序写入本地文件 |
| O1 / O2 文件 | `StorePack.restoreFile(File, File)` | 并行定位写入新 APK，成功后交付 |
| O1 / O2 流式 | `StorePack.restore(InputStream, OutputStream)` | 从本地文件输入流读取，按序写入文件输出流 |

StorePack 两个接口均使用 4 个工作线程。SDK 0.7.1 使用 40 MiB 分包预算。SDK 0.8.0 使用自动预算，每次调用从 40 MiB 开始，仅在遇到首个结构化分包时提高到 100 MiB。因此 O1 的预算始终为 40 MiB。预算只约束同时在途的分包缓冲。

每台设备对各自输入进行**冷读、热读各 6 轮**测试。每轮交错运行三种方法，同一缓存状态下六种排列各出现一次，每种方法在第一、第二和第三位各出现两次。O2 两种输入穿插测试，同一轮里冷读和热读的执行顺序相反。

**每次计时都使用独立的 ART 进程**。在手机上用 `app_process64` 启动[驱动](BenchDriver.java)，调用 Demo 的 [Benchmark](../../android/demo/src/main/java/io/github/zzjzzj1/storepack/demo/Benchmark.java)。每个进程只测一次，不预热解码器。计时包含还原路径上的原生库加载、文件打开、解码、写入和关闭。进程启动、传输输入、准备缓存、结果比对及系统安装不计时，不强制刷盘。

**冷读和热读只描述输入文件的页缓存**。识别输入格式后、计时前，冷读使用 `POSIX_FADV_DONTNEED`，热读预读整个输入。三台手机的页大小均为 4 KiB。`mincore` 必须确认冷读时驻留页为零，热读时全部驻留。

**设备状态**在每组三次计时的首尾检查。保留热状态为 0、电池温度低于 42 °C、八核在线且计时进程可用核心包含大核的结果。检查点不能排除测量期间所有瞬时调频或后台负载。

计时记录中没有每次还原前的进程内存基线，因此不列出峰值内存增量。

## 逐字节验证

服务端校验生成的压缩包。设备在计时前核对输入摘要，每次还原后独立打开输出和参考 APK，检查长度并逐块比较全部字节。下表按实际输出文件计数，单个分片不单独计数。

| 检查 | 输入数 × 设备数 | 每份输入每台设备的输出数 | 输出总数 |
| --- | ---: | ---: | ---: |
| O1 交错计时，Zstd JNI、文件和流式各 12 次 | 100 × 3 | 36 | 10,800 |
| O2 交错计时，Zstd JNI、文件和流式各 12 次 | 200 × 3 | 36 | 21,600 |
| O1 独立回归，整包文件和流式各一次 | 200 × 3 | 2 | 1,200 |
| O1、O2 独立回归，各使用三个分段接口 | 200 × 3 | 6 | 3,600 |
| **全部逐字节一致** | | | **37,200** |

独立回归使用 SDK 0.8.0。O1 的免压缩模拟包参与整包和分段正确性验证，耗时对比只使用原签名包。

服务端通过 `split` 生成分片，每份 APKR 最多分成 4 片。手机依据原包的连续帧范围构造分片，并与 CLI 输出的每份分片核对 SHA-256。每种模式分别验证以下三条路径，比较对象均为重组后的完整文件。

1. 按序调用 `restoreSegment(input, output)` 写入同一个输出流。
2. 逆序提交 `restoreSegment(input, file, apkOffset)`，两个任务并发写入同一工作文件的不同区间。
3. 逆序提交 `restoreFileSegment(source, file, apkOffset)`，同样并发写入不同区间。

分段回归中，每个 SDK 实例使用 2 个工作线程，固定 25 MiB 预算，以分片的 APK 长度为输出上限。重组成功后删除设备上的测试输出。代码见 [VerifyParts.java](VerifyParts.java)。

## 如何读表

单个应用的耗时按设备、输入、方法和缓存状态分别取 6 次实测的中位数。汇总时对每台设备按各组还原后的总字节数折算，先计算再四舍五入。

```text
下载降幅          = (Σ Zstd 字节数 − Σ 当前模式字节数) / Σ Zstd 字节数
每 100 MiB 耗时   = 100 × Σ 各应用还原耗时中位数 / Σ 对应 APK 大小（MiB）
耗时差值          = 当前模式耗时 − 同组 Zstd JNI 耗时
串行下载与还原用时 = 下载大小 / 下载速度 + 冷读还原耗时
```

固定网速下的链路时间属于估算。实测输入和输出均为本地文件，没有测量网络下载与还原重叠、安装会话写入、系统安装或首次启动时间。

## 数据与实现

| 文件 | 内容 |
| --- | --- |
| [cases.csv](cases.csv) | 200 份输入的名称、版本、代码条目统计，以及 APK、Zstd、O1 和 O2 的字节数与 SHA-256 |
| [O3 配置](o3/run.json) · [O3 包体](o3/sizes.csv) | 两组输入的各模式字节数、采用 DEFLATE 的 DEX 和 SO 数量、O3 外层帧数、输入与产物摘要、逐字节比对结果 |
| [O1 测试配置](o1/run.json) · [O2 测试配置](run.json) | 设备、SDK、测试程序和数据文件的摘要 |
| [O1 逐应用结果](o1/results.csv) · [O2 逐应用结果](results.csv) | 分别为 600、1,200 行，含下载量、耗时中位数和相对同组 Zstd 的差值 |
| [O1 逐轮计时](o1/trials.csv) · [O2 逐轮计时](trials.csv) | 分别记录 10,800、21,600 次计时的执行顺序、缓存驻留页、还原耗时和 CPU 总时间 |
| [parts.csv](parts.csv) | O1、O2 每片的 APKR 帧范围、还原后的 APK 区间和分片摘要 |
| [checks.csv](checks.csv) | 三台设备的整包与分段回归记录，按设备、应用、输入和模式分组 |
| [report.py](report.py) | 校验数据、重新计算汇总和明细，生成 README 中的基准数据和发布说明 |

在 [O1 测试配置](o1/run.json) 中，按设备的 `sdk_version` 查找 `builds` 中对应的 SDK 版本和测试程序摘要。`trials.csv` 中的 `restore_ns` 为还原耗时。`process_cpu_ns` 是进程 CPU 时钟读数之差，累计所有线程，其采样范围还包含紧邻还原的文件检查。两项单位均为纳秒。

`checks.csv` 中的五个接口列记录**独立回归次数**。O2 的整包输出已逐轮比对，归入 `trials.csv`，因此在独立回归中只计三个分段接口。

[交错顺序](run-app.sh) · [单组执行](round.sh) · [缓存与资源采样](trialclock.c) · [输入同步](sync_inputs.c) · [逐字节校验](compare.c) · [本地文件与管道验证](verify_apps.py)
