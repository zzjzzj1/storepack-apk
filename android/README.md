# StorePack Android SDK

[配套 Android AAR](demo/libs/) · [安装会话示例](examples/StoreInstall.java) · [分段还原](#分段还原) · [Demo](demo/)

服务端使用 StorePack CLI 生成 `.apkr`，客户端通过 AAR 还原原始签名 APK。支持 Android 7.0（API 24）及以上的 **32 位和 64 位 ARM 进程**。

同一个 AAR 支持 O1、[O2](../docs/o2.md) 和分段还原。服务端通过 [v0.8.0 CLI](https://github.com/zzjzzj1/storepack-apk/releases/tag/v0.8.0) 选择模式，解码器自动识别每个帧的处理方式，无需在 Java 层传入 `-O2`。

- **O1 适合保留现有下载链路的商店。** 下载器照常完成整包下载和断点续传，在安装前用 `restoreFile` 生成 APK，或用 `restore` 直接写入安装会话。
- **DEX 已免压缩的应用建议直接使用 O2。** 如果 SO 也以 ZIP STORED 保存，整包下载完成后优先用 [`restoreFile`](#4-restorefile-还原到本地-apk)。在 [100 款 DEX/SO 免压缩模拟包的真机测试](../README.md#真机基准)中，多线程文件还原可以比单线程 Zstd JNI 更快。顺序输出和分片接口的耗时需分别评估。
- **O2 需要重建压缩流时，推荐分片下载，边下载边还原。** 服务端用 [`split`](../README.md#服务端分片下载) 生成独立分片。下载器将每片的 HTTP 响应流交给 [`restoreSegment(input, workingApk, part.apkOffset)`](#分段还原)，让传输和解码同时进行。各片可乱序完成，中断后只需重试失败的分片。

**StorePack 提供两个整包接口和三个分段接口**，都需要在工作线程同步调用，成功时返回本次写出的 APK 字节数。

- `long restoreFile(File source, File target)` 将已下载的 APKR 还原到新的本地 APK 文件。
- `long restore(InputStream source, OutputStream target)` 从文件流或网络响应流读取 APKR，按序写入目标流，可直接对接安装会话。
- `long restoreSegment(InputStream input, OutputStream output)` 从一份独立 APKR 分片读取，顺序写入目标流。
- `long restoreSegment(InputStream input, File target, long apkOffset)` 从分片响应流读取，直接写入工作文件的指定位置。
- `long restoreFileSegment(File source, File target, long apkOffset)` 并行解码本地分片，定位写入工作文件。

| 已有的下载或安装链路 | 推荐接口 | 磁盘上的数据 |
| --- | --- | --- |
| 厂商极速安装，安装器可直接消费已还原的文件 | `restoreFile(source, target)` | 已下载的 APKR 和一份 APK |
| 先完成下载和断点续传，再写入系统安装会话 | `restore(fileInput, sessionOutput)` | 已下载的 APKR 和会话内的一份 APK |
| 已能取得完整 HTTP 响应流，边下载边写入系统安装会话 | `restore(responseInput, sessionOutput)` | 仅会话内的 APK，下载器自行缓存的内容另计 |
| 分片按序交付到同一个安装会话 | `restoreSegment(partInput, sessionOutput)` | 会话内的一份 APK |
| 分片到达顺序不固定，下载完成前就要开始还原 | `restoreSegment(partInput, workingApk, apkOffset)` | 共享的 APK 工作文件 |
| 分片已下载到本地，按片重试或跨进程续传 | `restoreFileSegment(partFile, workingApk, apkOffset)` | 分片文件和共享的 APK 工作文件 |

## 1. 接入 AAR

从 [Release](https://github.com/zzjzzj1/storepack-apk/releases/download/v0.8.0/storepack-android-0.8.0.aar) 或 [demo/libs/](demo/libs/) 取得 `storepack-android-0.8.0.aar`，复制到应用模块的 `app/libs/`，在 `app/build.gradle.kts` 或 `app/build.gradle` 中添加依赖。

```kotlin
dependencies {
    implementation(files("libs/storepack-android-0.8.0.aar"))
}
```

AAR 包含 Java API、R8 规则和 Zstd 解码器。添加这一项依赖即可使用，宿主已有的 Zstd 可继续使用。SDK 不申请权限，不依赖特定的网络库或安装框架。

| 应用进程 | ABI | 默认 APK 输出上限 |
| --- | --- | ---: |
| 32 位 ARM | `armeabi-v7a` | 4 GiB 减 1 字节 |
| 64 位 ARM | `arm64-v8a` | 4 GiB |

若应用设置了 `ndk.abiFilters`，请保留对应的 ABI。其他架构的进程可使用原 APK 分发链路。AAR 内的代码支持 16 KiB 页面，宿主打包时也需满足 [Android 页面大小要求](https://developer.android.com/guide/practices/page-sizes)。

## 2. 服务端生成分发包

在签名完成后运行以下命令。客户端 SDK 不包含打包入口。

```sh
storepack-apk pack base.apk base.apkr --level 19 --threads 8
storepack-apk restore base.apkr checked.apk
cmp base.apk checked.apk
```

分发前建议试还原并逐字节比对。商店清单应提供原 APK 字节数、APKR 下载字节数、分发格式及对应 URL，并保留可回退的原包地址。

客户端可将配套 CLI 生成的 `.apkr` 文件传给 `restoreFile`，也可将其输入流传给 `restore`。普通 APK 和裸 Zstd 文件不能直接传入 SDK。

## 3. 配置还原任务

```java
import io.github.zzjzzj1.storepack.StorePack;
import java.io.IOException;

StorePack sdk = new StorePack();

// 也可以按单次下载的可信元数据配置上限
StorePack configured = new StorePack.Builder()
        .setThreads(4)
        .setMaxApkBytes(expectedApkBytes)
        .build();
```

| 参数 | 默认值 | 含义 |
| --- | ---: | --- |
| `setThreads(int)` | 4 | 1～16 个解码工作线程，额外的调用线程负责协调和流式 I/O |
| `setBufferBudgetMiB(int)` | O1 为 40，O2 为 100 | 每次还原的在途分包共享预算，单位 MiB，最低 25 MiB（`StorePack.MIN_BUFFER_BUDGET_MIB`）。预算较小时可能降低并行度 |
| `setMaxApkBytes(long)` | 4 GiB | 允许输出的最大 APK 字节数，必须大于 0。32 位进程的有效上限最多为 4,294,967,295 字节。SDK 在分配 APK 输出空间或写出首字节前检查声明大小 |

所有接口都支持自动预算。每次调用从 40 MiB 开始，遇到首个 O2 结构化分包时提高到 100 MiB，按需分配，无需预读整个文件。没有结构化分包时保持 40 MiB。调用 `setBufferBudgetMiB(40)` 后，O1 和 O2 都固定使用 40 MiB。调用方也可以指定其他不低于 25 MiB 的值。

实例配置不可变，可跨任务复用。每次调用分别创建解码线程池并计入一份缓冲预算。并发下载多个应用或多个分片时，商店还应限制同时还原的任务数。进程 RSS 还包括 JVM、线程栈、Zstd 上下文等。每个 Java 输入流或输出流各复用一个 128 KiB 数组。大 STORED 帧还需要 Zstd 窗口，允许的窗口上限为 128 MiB。O2 为每个非空、未加密的 ZIP STORED 或 DEFLATE 类型 DEX 和 SO 单独封装一帧。大条目的帧内分段路径按 24.25 MiB 预留，可逐段读写，无需缓存整个展开文件。

`expectedApkBytes` 是来自可信清单的**原 APK 大小**。APKR 的 HTTP `Content-Length` 对应下载量。配置上限只限制最大值，调用方仍应核对返回字节数。

## 4. restoreFile 还原到本地 APK

```java
File apkr = new File(downloadDir, "base.apkr");
File apk = new File(stagingDir, "base.apk");
long written = configured.restoreFile(apkr, apk);
if (written != expectedApkBytes) {
    throw new IOException("Unexpected APK size");
}
// 通过商店校验后，将 apk 交给已有极速安装链路。
```

源文件须已下载完整。每个任务使用独立的应用私有目录，目标父目录须存在且可写，目标文件须尚未创建。SDK 保留源文件和已有目标。**以接口成功返回作为文件可用的信号**，轮询文件是否存在可能过早开始安装。

所有 APKR 都使用同一套文件调度。工作线程按偏移独立读写各自的区间，完成一帧就释放该帧的预算。即使前面的帧尚未完成，后面的帧也能写到指定位置。SDK 在目标目录内完成写入和更名，只需一份 APK 的空间，不主动强制刷盘。多个任务竞争同一目标文件时只有一个能成功。解码失败时 SDK 清理临时文件，进程异常退出后由商店回收废弃任务目录。

## 5. restore 顺序写入安装会话

同一份 APKR 也可以用流式接口还原。即使输入是本地的 `FileInputStream`，SDK 也会按序输出，适合直接写入 `PackageInstaller.Session`。

```java
try (InputStream in = new FileInputStream(apkr);
     OutputStream out = session.openWrite("base.apk", 0, expectedApkBytes)) {
    long written = configured.restore(in, out);
    if (written != expectedApkBytes) {
        throw new IOException("Unexpected APK size");
    }
    session.fsync(out);   // 按需调用，传 openWrite 返回的原始流
}
// 完成业务校验并关闭写入流后才可提交
session.commit(statusReceiver);
```

[StoreInstall.java](examples/StoreInstall.java) 演示如何创建安装会话、写入单个 APK、提交安装，以及在失败时放弃未提交的会话。拆分安装需要为每个 APK 准备独立的写入流。

```text
本地 FileInputStream ─┐
                      ├─► restore(in, out) ─► 会话输出流 ─► 安装目录
HTTP 响应输入流 ──────┘                       ↑
                                     session.openWrite(...)
```

- **边下载边还原**时，检查 HTTP 状态和响应范围后，把从首字节开始的单个 APKR 响应体传给 `restore`。例如，使用 OkHttp 的 `response.body().byteStream()`。无需等待下载完成。网络超时、取消和资源关闭由调用方负责。
- 解码器允许短读，按序写出。读写回调都在调用线程上执行。输入必须在单个 APKR 末尾返回 EOF，尾部多余数据也会报错。不要传入长连接的裸流、乱序下载分片或从 APKR 中间开始的 Range 响应。
- 两个流都由调用方持有。SDK 不关闭流、不主动 flush 或 fsync，也不调用安装 API。使用额外的输出缓冲时，先 flush 再对原始会话流调用 `session.fsync`。提交前要关闭所有写入流。提交结果通过系统回调获取，详见 [PackageInstaller.Session](https://developer.android.com/reference/android/content/pm/PackageInstaller.Session#openWrite(java.lang.String,long,long))。
- 下载中断时，APKR 输入偏移和 APK 输出偏移通常不同。整包模式可以先续传完整 APKR，再从头还原到新会话。分片模式可以单独重试未完成的文件区间。

### 分段还原

服务端运行 `storepack-apk split base.apkr parts --parts 8` 生成 8 个可独立还原的分片和 [manifest.json](../README.md#服务端分片下载)。分片数量不能超过原包的外层帧数。三个接口都从一份分片文件的开头读到 EOF，不能直接输入原始 APKR 中间的一段字节。每个分片只还原出 APK 的一部分。

**准备分片任务。** 以下示例中的 `manifest`、`part` 是下载器从可信清单解析出的对象。长度和偏移按 Java `long` 处理。核对每片的下载字节数 `part.apkrLength`，按 `index` 检查所有 `apkOffset` 和 `apkLength` 连续且无重叠，总长应等于 `manifest.apkLength`。重试时使用同一版本的清单和分片。`responseBody` 是当前分片从首字节开始的 HTTP 响应流，可在下载过程中直接读取。

```java
StorePack decoder = new StorePack.Builder()
        .setThreads(2)
        .setBufferBudgetMiB(25)
        .setMaxApkBytes(part.apkLength)
        .build();
```

`setMaxApkBytes` 限制本次调用写出的字节数。对文件目标，SDK 在写入前还会检查从 `apkOffset` 到文件末尾的可用字节数。SDK 无法从目标文件推断下一片的起点，务必按清单设置**本片还原长度**为上限。声明过大的分片会在写入前被拒绝，声明过小的分片通过核对返回值识别。

**按序写入一个输出流。** 按索引顺序逐片执行。一次只允许一个任务写入 `sessionOutput`。

```java
try (InputStream input = responseBody) {
    long written = decoder.restoreSegment(input, sessionOutput);
    if (written != part.apkLength) throw new IOException("Incomplete segment");
}
```

**O2 推荐方式，边下载边定位写入同一个工作文件。** 下载器只在新建任务时执行一次初始化。以下文件保存在应用私有目录，父目录需已存在。

```java
File workingApk = File.createTempFile("storepack-", ".apk.tmp", taskDir);
try (java.io.RandomAccessFile f = new java.io.RandomAccessFile(workingApk, "rw")) {
    f.setLength(manifest.apkLength);
}
```

任务可以按任意顺序执行。网络流直接写文件只通过 JNI 读取输入，解码后的数据在原生层定位写入。

```java
try (InputStream input = responseBody) {
    long written = decoder.restoreSegment(input, workingApk, part.apkOffset);
    if (written != part.apkLength) throw new IOException("Incomplete segment");
}
```

如果分片已在磁盘上，直接使用文件路径。源文件和目标文件必须不同。

```java
long written = decoder.restoreFileSegment(partFile, workingApk, part.apkOffset);
if (written != part.apkLength) throw new IOException("Incomplete segment");
```

文件目标由调用方管理。SDK 不创建、清空、更名或删除它。只允许同时写入互不重叠的区间，写入期间不能替换或调整文件大小。每次调用拥有独立的线程和缓冲预算。例如两个并发分片各使用 2 个工作线程、25 MiB 分包预算，合计最多 4 个工作线程、50 MiB 分包预算，进程总内存另计。

**恢复与交付。** 仅当调用成功且字节数吻合后才记录该片完成。某片失败时，等待该任务退出，再从该片开头覆盖原区间。继续已有任务时复用原工作文件，校验已完成的部分。文件长度在初始化时就已设定，不能用于判断任务完成。所有分片完成并通过整包校验后，由商店交付 APK。

## 6. 失败处理

所有接口成功时均返回 `long` 型的 APK 写入字节数。预算低于 25 MiB、`apkOffset` 为负等参数错误会抛出 `IllegalArgumentException`，空引用抛出 `NullPointerException`。输入损坏、版本不支持、输出超过限制、文件读写错误以及解码缓冲或 Zstd 工作区分配失败会抛出 `IOException`。Java 流自身抛出的异常会原样传回。

分包预算只约束调度。Java 堆耗尽仍可能触发 `OutOfMemoryError`，系统也可能直接终止进程。安装任务应在重启时检查并清理未完成的输出。

失败后不能提交安装。输出流可能已经写出部分甚至全部字节，不能直接追加重试。请放弃未提交的会话，重新建立输出流。定位写入的工作文件可以保留，按片重试。校验发布清单、来源及 APK 签名仍由应用商店和 Android 原有流程负责。

## 7. 构建和验证

以下命令用于从源码构建和验证 AAR。使用已发布的 AAR 可跳过本节。构建需要 Python 3.9+、JDK 17、仓库指定的 Rust 工具链和 Android NDK。在仓库根目录执行，使用 `ANDROID_NDK_HOME` 或 `--ndk` 指定 NDK。

```sh
rustup target add aarch64-linux-android armv7-linux-androideabi
python3 android/build.py
python3 android/test.py
python3 android/test.py --device YOUR_ADB_SERIAL \
    --aar dist/android/storepack-android-0.8.0.aar
```

AAR 和 SHA-256 校验文件位于 `dist/android/`。构建脚本同时更新 [demo/libs/](demo/libs/) 中的 AAR 和版本文件。设备测试需要 `ANDROID_HOME`、SDK Platform 和 Build Tools。测试使用 CLI 生成的 O1 和 O2 分片，验证经 R8 优化后的五个接口，覆盖顺序输出、并发定位写入、越界拒绝和单片失败重试。

设备测试默认按设备报告的 ABI 顺序选择首个支持的架构。可加 `--abi armeabi-v7a` 或 `--abi arm64-v8a` 指定测试进程，设备须支持对应架构。主机和设备测试均可加 `--large`，逐字节核对文件和流式接口超过 2 GiB 的合成输出，并验证两种定位写入接口能在 2 GiB 以后的偏移还原 O1 和 O2 分片。运行前请预留至少 2.5 GiB 可用存储。
