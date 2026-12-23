# StorePack Android SDK

[配套 Android AAR](demo/libs/) · [安装会话示例](examples/StoreInstall.java) · [分段还原](#分段还原) · [缓存续传](#断网后复用本地缓存) · [Demo](demo/)

服务端使用 StorePack CLI 生成 `.apkr`，客户端通过 AAR 还原原始签名 APK。支持 Android 7.0（API 24）及以上的 **32 位和 64 位 ARM 进程**。

服务端选择 O1、[O2](../docs/o2.md)、[O3](../docs/o3.md) 或 [O4](../docs/o4.md) 打包。客户端按帧头自动识别，Java 调用无须传入模式。建议将服务端 CLI 和客户端 SDK 作为一组发布，并按客户端支持的格式分发。

- **需要顺序写入安装会话且 DEX 和 SO 均免压缩时，推荐 O3。** 客户端还原这些条目时可直接写回原始字节，省去重建 DEFLATE 流的工作。整包下载完成后可直接调用 [`restoreFile`](#4-restorefile-还原到本地-apk)。
- **以减少下载量为先，且可以生成本地文件时，可选 O4。** 完整文件用 `restoreFile`，单条响应流用 `restoreToFile`，多路分组下载使用[共享文件会话](#o4-分组下载与恢复)。
- **需要更细的分片或更低的分包预算时，可选 O2。** O2 将入选的 DEX 和 SO 各自封装为独立帧。默认分包预算为 100 MiB，O3 为 133 MiB。优先考虑本地还原速度时，可对照[三机热读数据](../README.md#真机基准)评估。
- **希望保留现有下载链路时，可选 O1。** 下载器照常完成整包下载和断点续传，在安装前生成 APK，或用 `restore` 直接写入安装会话。

**支持分片时，建议 O2 和 O3 边下载边还原。** 服务端用 [`split --parts auto`](../README.md#服务端分片下载) 为每个外层帧生成一片。将分片响应流交给 [`restoreSegment(input, workingApk, part.apkOffset)`](#分段还原)，各片可乱序完成，断网后可[复用本地缓存](#断网后复用本地缓存)。若仅 DEX 免压缩，SO 仍用 DEFLATE，请用实际签名包测量还原耗时。

还原操作为同步调用，应在工作线程执行。`restoreFile` 和 `restoreToFile` 接受四种模式的整包。O1～O3 还支持顺序输出和独立分片，O4 使用共享目录还原各组。

- `long restoreFile(File source, File target)` 将已下载的 APKR 还原到新的本地 APK 文件。
- `long restoreToFile(InputStream source, File target)` 将完整下载流还原到新的本地 APK 文件。
- `O4Session openFileRestore(File index, File workingApk)` 为 O4 分组下载打开共享会话。
- `long restore(InputStream source, OutputStream target)` 从文件流或网络响应流读取 APKR，按序写入目标流，可直接对接安装会话。
- `long restoreSegment(InputStream input, OutputStream output)` 从一份独立 APKR 分片读取，顺序写入目标流。
- `long restoreSegment(InputStream input, File target, long apkOffset)` 从分片响应流读取，直接写入工作文件的指定位置。
- `long restoreFileSegment(File source, File target, long apkOffset)` 并行解码本地分片，定位写入工作文件。

| 已有的下载或安装链路 | 推荐接口 | 磁盘上的数据 |
| --- | --- | --- |
| 厂商极速安装，安装器可直接消费已还原的文件 | `restoreFile(source, target)` | 已下载的 APKR 和一份 APK |
| O4 一条网络响应，下载时写入本地文件 | `restoreToFile(responseInput, target)` | 一份本地 APK |
| O4 分组并发下载或恢复 | `openFileRestore(index, workingApk)` | 共享目录、工作文件和下载器选择保留的缓存 |
| O1～O3 先完成下载和断点续传，再写入系统安装会话 | `restore(fileInput, sessionOutput)` | 已下载的 APKR 和会话内的一份 APK |
| 已能取得完整 HTTP 响应流，边下载边写入系统安装会话 | `restore(responseInput, sessionOutput)` | 仅会话内的 APK，下载器自行缓存的内容另计 |
| 分片按序交付到同一个安装会话 | `restoreSegment(partInput, sessionOutput)` | 会话内的一份 APK |
| 分片到达顺序不固定，下载完成前就要开始还原 | `restoreSegment(partInput, workingApk, apkOffset)` | 共享的 APK 工作文件，可选[缓存未完成分片](#断网后复用本地缓存) |
| 分片已下载到本地，按片重试或跨进程续传 | `restoreFileSegment(partFile, workingApk, apkOffset)` | 分片文件和共享的 APK 工作文件 |

## 1. 接入 AAR

使用本分支 [Demo 随附的预览 AAR](demo/libs/storepack-android-0.11.0-preview.1.aar)，或[从源码构建](#7-构建和验证)。同时支持 O1～O4。将 AAR 放入应用模块的 `app/libs/`，在 `app/build.gradle.kts` 或 `app/build.gradle` 中添加依赖。

```kotlin
dependencies {
    implementation(files("libs/storepack-android-0.11.0-preview.1.aar"))
}
```

AAR 包含 Java API、R8 规则、Zstd 和 Brotli 解码器。添加这一项依赖即可使用，宿主已有的 Zstd 可继续使用。SDK 不申请权限，不依赖特定的网络库或安装框架。

| 应用进程 | ABI | 默认 APK 输出上限 |
| --- | --- | ---: |
| 32 位 ARM | `armeabi-v7a` | 4 GiB 减 1 字节 |
| 64 位 ARM | `arm64-v8a` | 4 GiB |

若应用设置了 `ndk.abiFilters`，请保留对应的 ABI。其他架构的进程可使用原 APK 分发链路。AAR 内的代码支持 16 KiB 页面，宿主打包时也需满足 [Android 页面大小要求](https://developer.android.com/guide/practices/page-sizes)。

## 2. 服务端生成分发包

签名完成后，按分发方式选择一种打包命令。客户端 SDK 不包含打包入口。

**整包下载**可选择任一模式。下例使用默认的 O1。对 DEX 和 SO 均免压缩的 APK，建议在 `pack` 时指定 `-O3`。

```sh
storepack-apk pack base.apk base.apkr --level 19 --threads 8
storepack-apk restore base.apkr base-checked.apk
cmp base.apk base-checked.apk
```

**O4 分组下载**会生成一个共享目录及多个 Brotli 分组，详见[打包和验证](../docs/o4.md#打包和验证)。

**O3 分片下载**用 `-O3` 打包并校验，再按外层帧生成独立分片。默认的 128 MiB 是每帧还原后的目标大小，下载器按清单中各片的 `apkrLength` 安排网络请求。

```sh
set -e
storepack-apk pack base.apk base-o3.apkr -O3 --threads 8
storepack-apk restore base-o3.apkr base-o3-checked.apk
cmp base.apk base-o3-checked.apk
storepack-apk split base-o3.apkr parts --parts auto
```

分发前建议试还原并逐字节比对。商店清单应提供原 APK 字节数、APKR 下载字节数、分发格式及对应 URL，并保留可回退的原包地址。

客户端可将配套 CLI 生成的 `.apkr` 文件传给 `restoreFile`，O1～O3 也可将输入流传给 `restore`。普通 APK 和裸 Zstd 文件不能直接传入 SDK。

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
| `setBufferBudgetMiB(int)` | O1 为 40，O2 为 100，O3 为 133，O4 为 178 | 每次还原的在途分包共享预算，单位 MiB，最低 25 MiB（`StorePack.MIN_BUFFER_BUDGET_MIB`）。预算较小时可能降低并行度 |
| `setMaxApkBytes(long)` | 4 GiB | 允许输出的最大 APK 字节数，必须大于 0。32 位进程的有效上限最多为 4,294,967,295 字节。SDK 在分配 APK 输出空间或写出首字节前检查声明大小 |

所有接口都支持自动预算。O4 使用 178 MiB，其中 2 MiB 供目录使用，每组独立预留 19 MiB 给 Brotli 和输入缓冲，25 MiB 给记录工作区。1～4 组并发分别需要 46、90、134、178 MiB。低于 46 MiB 时 O4 返回 `IOException`。详见[调度与预算](../docs/o4.md#调度与预算)。

O1～O3 从 40 MiB 开始，读到首个 O2 结构化帧时提高到 100 MiB，读到 O3 分组帧时使用 133 MiB。缓冲区按需分配。调用 `setBufferBudgetMiB` 后，整个还原过程都使用指定预算。

O3 需要同时容纳 Zstd 窗口、解码开销和至少一条还原记录。显式固定为 25 或 40 MiB 时，较大的 O3 帧可能触发 `IOException`。按协议上界，58 MiB 足以调度一条记录，建议保留 133 MiB 自动预算，为外层解码器和四条最大记录留出空间。详见[分包预算](../docs/o3.md#客户端调度与内存)。

实例配置不可变，可跨任务复用。O1～O3 的独立还原调用各自使用一份预算，同一个 `O4Session` 内的请求共享预算。并发下载多个应用或多个分片时，商店还应限制同时还原的任务数。进程 RSS 还包括 JVM、线程栈、Zstd 上下文等。每个 Java 输入流或输出流各复用一个 128 KiB 数组。大 STORED 帧还需要 Zstd 窗口，允许的窗口上限为 128 MiB。O2 为每个非空、未加密的 ZIP STORED 或 DEFLATE 类型 DEX 和 SO 单独封装一帧。

O2 大条目采用结构化分段时，调用线程顺序解开一帧 Zstd，多个工作线程可并行还原帧内记录。文件接口按位置写入，顺序流在调用线程上按序交付。解码器最多预留 9 MiB，单条记录的工作区最多 16 MiB。默认预算 100 MiB，显式设置 25 MiB 时仍可逐条还原。详见[帧内调度](../docs/o2.md#大文件与流式还原)。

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

对 O1 和 O2 普通分包，工作线程按偏移独立读写各自的区间。对 O2 大条目结构帧和 O3 分组帧，调用线程顺序解开外层帧，工作线程并行处理记录并写到各自的偏移。任务完成即释放相应预算。即使前面的帧尚未完成，后面的帧也能写到指定位置。SDK 在目标目录内完成写入和更名，只需一份 APK 的空间，不主动强制刷盘。多个任务竞争同一目标文件时只有一个能成功。解码失败时 SDK 清理临时文件，进程异常退出后由商店回收废弃任务目录。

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

服务端用 `split` 生成独立分片和 [manifest.json](../README.md#服务端分片下载)。使用 `--parts auto` 时每帧一片，使用 `--parts N` 时按下载大小合并相邻帧。分片数量不能超过原包的外层帧数。三个分段接口都从独立分片的开头读到 EOF，不能直接输入原始 APKR 中间的一段字节。

O3 推荐每帧一片。若一个分片包含多个外层帧，重新调用 SDK 时需从该片的第一帧开始。详见[分组与恢复粒度](../docs/o3.md#选择恢复粒度)。

**准备分片任务。** 以下示例中的 `manifest`、`part` 是下载器从可信清单解析出的对象。长度和偏移按 Java `long` 处理。核对每片的下载字节数 `part.apkrLength`，按 `index` 检查所有 `apkOffset` 和 `apkLength` 连续且无重叠，总长应等于 `manifest.apkLength`。重试时使用同一版本的清单和分片。`responseBody` 是当前分片从首字节开始的 HTTP 响应流，可在下载过程中直接读取。

```java
StorePack decoder = new StorePack.Builder()
        .setThreads(2)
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

**O2 和 O3 推荐边下载边定位写入同一个工作文件。** 下载器只在新建任务时执行一次初始化。以下文件保存在应用私有目录，父目录需已存在。

```java
File workingApk = File.createTempFile("storepack-", ".apk.tmp", taskDir);
try (java.io.RandomAccessFile f = new java.io.RandomAccessFile(workingApk, "rw")) {
    f.setLength(manifest.apkLength);
}
```

各片可以按任意顺序执行。使用网络输入流时，SDK 通过 JNI 读取输入，在原生层从 `apkOffset` 起按序写出该片。使用本地分片文件时，工作线程可直接写入片内不同偏移。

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

文件目标由调用方管理。SDK 不创建、清空、更名或删除它。只允许同时写入互不重叠的区间，写入期间不能替换或调整文件大小。每次调用拥有独立的线程和缓冲预算。例如两个并发的 O1 分片各使用 2 个工作线程、25 MiB 分包预算，合计最多 4 个工作线程、50 MiB 分包预算，进程总内存另计。

**恢复与交付。** 每份清单使用独立的工作文件。同一文件区间由下载器保证同一时间只有一个写入任务，SDK 不跨调用加锁。请求取消后，等原还原调用实际返回或抛出异常，再从该片开头覆盖原区间。只收到取消通知就重试，旧任务仍可能写入。仅当调用成功且字节数吻合后才记录该片完成。继续已有任务时复用原工作文件，校验已完成的部分。文件长度在初始化时就已设定，不能用于判断任务完成。所有分片完成并通过整包校验后，由商店交付 APK。

### 断网后复用本地缓存

**网络续传用已缓存的压缩字节数，写入 APK 用清单里的 `apkOffset`。** 如果上一次还原已经退出，新的 `restoreSegment` 调用要从该片第一个字节开始解码。下载器用 [`SequenceInputStream`](https://developer.android.com/reference/java/io/SequenceInputStream) 依次提供缓存前缀和网络后缀，已缓存的部分只需在本地重读。

#### 哪些数据需要保留

以下做法适用于服务端用 `split` 生成的**独立分片 URL**。下载器把任务和同一份发布清单绑定，记录工作文件路径、分片标识、资源版本和已完成的分片。不同打包结果即使 APK 版本号相同，也要分开管理。

- **已完成的分片**保留在工作 APK 中。重启时核对已完成区间，跳过校验通过的分片。不要重新创建或清空工作文件。
- **未完成的分片**各用一个私有的 `.partial` 文件。首次下载时，每读到一段网络数据，就把相同的字节追加到该片缓存并交给 SDK。只保存从第 0 字节开始的连续压缩数据，不要预分配这个缓存文件。若下载器本身有缓存，可直接复用。
- **重试时**先等待同一分片的还原任务退出，再确认缓存与当前分片的身份匹配。固定本次可用的前缀长度 `K`。即使缓存继续增长，本次也只从本地读取前 `K` 字节。

#### 下载到 24 MiB 时进程退出

假设分片大小为 64 MiB，缓存中有完整的前 24 MiB。重启后只需再下载 **40 MiB**，解码器仍会处理完整的 64 MiB。下表数值仅作示意，Java 中的偏移和长度均用 `long` 表示字节数。

| 变量 | 示例值 | 用途 |
| --- | ---: | --- |
| `part.apkrLength` | 64 MiB | 独立分片文件的总下载量，包含分片头 |
| `K` | 24 MiB | HTTP 请求从分片内偏移 25,165,824 字节处开始，偏移从 0 计 |
| `part.apkOffset` | 128 MiB | 在工作 APK 的这个位置开始覆盖该片的输出 |
| `part.apkLength` | 96 MiB | 本片应写出的 APK 字节数，写入区间为 [128, 224) MiB |

```mermaid
sequenceDiagram
    participant C as 本地分片缓存
    participant D as 商店下载器
    participant N as CDN
    participant S as StorePack
    participant A as 工作 APK
    D->>C: 核对分片身份，固定前缀为 24 MiB
    D->>N: 请求从 24 MiB 开始的后缀
    N-->>D: 206，确认资源和范围
    D->>S: restoreSegment(组合流, 工作文件, apkOffset)
    C-->>S: 先读本地 24 MiB
    S->>A: 从 128 MiB 开始覆盖该片已写入的字节
    loop 本地前缀读完后，逐段读取剩余 40 MiB
        N-->>D: 新的压缩字节
        D->>C: 仅追加新字节
        D-->>S: 返回同一段字节
        S->>A: 继续写入本片
    end
    S-->>D: 成功返回 96 MiB
    D->>D: 校验并持久化完成状态
    D->>C: 清理该片缓存
```

#### HTTP 请求与 Java 接入

示例用强 ETag 标识分片。分片 URL 和 ETag 由商店提供或由下载器记录，`split` 生成的清单只描述布局。请求的范围相对于独立的 `part.file`，无需加上 `sourceOffset` 或 `apkOffset`。使用原始字节传输，避免 HTTP 内容编码改变字节偏移。

```http
GET /parts/part-0001.apkr HTTP/1.1
Host: cdn.example.com
Accept-Encoding: identity
Range: bytes=25165824-
If-Range: "part-v1"
```

```http
HTTP/1.1 206 Partial Content
ETag: "part-v1"
Content-Range: bytes 25165824-67108863/67108864
Content-Length: 41943040
```

[`ResumePart.java`](examples/ResumePart.java) 是商店侧示例，可配合现有的 `HttpURLConnection` 下载器。传入尚未连接的 GET 请求。示例要求服务端返回预期的强 ETag，校验响应后才打开缓存写入端。已有完整分片时直接调用 `restoreFileSegment`，无需联网。

```java
HttpURLConnection request = (HttpURLConnection) partUrl.openConnection();
try {
    request.setConnectTimeout(connectTimeoutMs);
    request.setReadTimeout(readTimeoutMs);
    ResumePart.restore(request, strongETag, partialFile, part.apkrLength,
                       workingApk, part.apkOffset, part.apkLength);
} finally {
    request.disconnect();
}
// 完成商店校验，持久化分片完成标记，再删除 partialFile。
```

组合流的关键是**先读缓存，再读网络**。示例中的 `Slice` 限定每段的长度。第一段只读，第二段在读取网络响应时同时追加缓存。两个流不会在内存中拼成一个大数组。

```java
try (InputStream fullPart = new SequenceInputStream(
        new Slice(cache, start, null),
        new Slice(body, apkrLength - start, append))) {
    written = sdk.restoreSegment(fullPart, workingApk, apkOffset);
}
```

#### 断开后怎样选择恢复路径

| 情况 | 下载器处理 |
| --- | --- |
| 同一次 `read()` 内可以重连 | 从下一个尚未交给 SDK 的字节续传，重连期间不返回 EOF。连续的输入可保留当前解码状态 |
| 调用已失败或进程重启 | 从当前可信缓存长度重新请求。若再次中断时缓存已增至 36 MiB，下次只需下载 28 MiB，并从该片开头重新解码 |
| 返回 `206` | 核对资源标识、内容编码、`Content-Range` 的起止位置及总长。只有与预计后缀完全一致时才拼接 |
| 返回 `200` 完整分片 | 确认是同一资源后，从零重写当前片的缓存，不能把完整响应接在缓存前缀后 |
| 资源已改变、范围不符或返回 `416` | 停止拼接，重新核对清单和本地缓存。不能确认前缀有效时，丢弃该片缓存并重新下载。资源版本变化时另建下载任务 |
| 缓存完整但内容校验失败 | 丢弃损坏的缓存，重新获取该片，避免反复重放相同的坏数据 |

只在 SDK 成功返回、下载和输出长度符合清单、商店校验通过后记录分片完成。若要求掉电后也能恢复，应先确保对应文件数据已持久化，或在重启时重新校验。所有分片完成后再做整包校验并交付安装。直接写入顺序输出流时无法通过 `apkOffset` 覆盖已交付的字节，安装会话失败时按[会话示例](#5-restore-顺序写入安装会话)重建。

参考 [HTTP If-Range](https://www.rfc-editor.org/rfc/rfc9110.html#section-13.1.5) 和 [206 单段响应](https://www.rfc-editor.org/rfc/rfc9110.html#section-15.3.7.1)。

### O4 分组下载与恢复

O4 将每组内的记录直接写入 APK 的目标位置。一组可对应多段不相邻的输出，不能把 `.spg` 交给 `restoreSegment`。需要顺序写入安装会话时使用 O1～O3。

**本地整包**仍调用 `sdk.restoreFile(source, target)`，各组可以并行。**单条下载响应**使用 `restoreToFile`，读取目录后逐组解码，完成一条记录就定位写入。单个响应只使用一个解码器，提高 `setThreads` 不会让同一条流并行解码。两个接口都要求目标尚不存在，成功时才发布新文件。调用方负责关闭响应流。

```java
try (InputStream body = connection.getInputStream()) {
    long written = sdk.restoreToFile(body, targetApk);
    if (written != expectedApkBytes) {
        throw new IOException("Unexpected APK length");
    }
}
```

**分组并发下载**时服务端执行 `split app.apkr parts --parts auto`，客户端先取 `manifest.json` 和 `index.apkr`。确认清单版本为 2，模式为 O4，所有响应属于同一个分发对象。组号从 0 开始。下面用一个循环演示跨进程恢复，每个请求只读一组。示例中的 `completed` 是商店为这次分发保存的 `BitSet`，`openGroup` 和 `saveProgress` 由下载器实现。

```java
import io.github.zzjzzj1.storepack.O4Session;

// 工作文件仅供本次任务使用。恢复时重新打开同一份目录和工作文件。
try (O4Session session = sdk.openFileRestore(indexFile, workingApk)) {
    int groups = session.getGroupCount();
    if (session.getApkBytes() != expectedApkBytes || groups != manifestGroupCount) {
        throw new IOException("O4 index does not match manifest");
    }
    for (int id = 0; id < groups; id++) {
        if (completed.get(id) && session.reuseGroup(id)) {
            continue;
        }
        try (InputStream body = openGroup(id)) {
            session.restoreGroup(id, body);
        }
        session.syncData();
        completed.set(id);
        saveProgress(completed);
    }
    if (session.finish() != expectedApkBytes) {
        throw new IOException("Incomplete APK");
    }
}
// 关闭会话后执行商店原有的校验，校验通过再交付安装。
```

- **并发。** 多条下载线程共享一个 `O4Session`。每条线程调用 `restoreGroup` 或 `restoreGroups`，各自提供独立的响应流。由下载器串行提交完成状态，所有请求退出后再调用 `finish` 和 `close`。同一会话拒绝重复或重叠的组。切勿让多个会话或进程同时写同一个文件。
- **多组响应。** 指定 `--parts N` 后，一片可能含多个连续组。使用清单字段调用 `session.restoreGroups(part.firstGroup, part.groupCount, body)`。输入必须恰好在最后一组结束时返回 EOF。请求失败时可以重试整个请求。
- **断网。** 未完成的组可以保留已下载的压缩前缀。确认对象身份和 HTTP Range 响应后，用 [`SequenceInputStream`](#断网后复用本地缓存) 把本地前缀和剩余下载流串起来，从该组开头解码。响应中不带目录。
- **进程重启。** 先以原来的分发标识找到目录、进度和工作文件。调用 `reuseGroup` 会检查对应输出区间，成功就能跳过该组，失败则重新提交该组。工作文件可能已预设为整包长度，不能凭长度推断完成状态。分发对象变化时须另建任务。
- **持久化。** `syncData` 只刷工作文件，完成记录由调用方保存。允许批量刷盘，顺序为写完一批、刷盘、持久化该批完成状态。`finish` 检查所有组已完成及文件长度，`close` 释放资源，二者都不会替商店重命名工作文件或完成签名验证。

更多示例见 [O4 目录和分片格式](../docs/o4.md#分片和中断恢复)及 [SDK 测试](tests/StorePackTest.java)。

## 6. 失败处理

整包、分片和组还原成功时返回 `long` 型的 APK 写入字节数。预算低于 25 MiB、`apkOffset` 为负等参数错误会抛出 `IllegalArgumentException`，空引用抛出 `NullPointerException`。输入损坏、版本不支持、输出超过限制、文件读写错误以及解码缓冲、Brotli 或 Zstd 工作区分配失败会抛出 `IOException`。Java 流自身抛出的异常会原样传回。

分包预算只约束调度。Java 堆耗尽仍可能触发 `OutOfMemoryError`，系统也可能直接终止进程。安装任务应在重启时检查并清理未完成的输出。

失败后不能提交安装。输出流可能已经写出部分甚至全部字节，不能直接追加重试。请放弃未提交的会话，重新建立输出流。定位写入的工作文件可以保留，按片重试。校验发布清单、来源及 APK 签名仍由应用商店和 Android 原有流程负责。

## 7. 构建和验证

以下命令用于从源码构建和验证 AAR。使用已发布的 AAR 可跳过本节。构建需要 Python 3.9+、JDK 17、仓库指定的 Rust 工具链和 Android NDK。在仓库根目录执行，使用 `ANDROID_NDK_HOME` 或 `--ndk` 指定 NDK。

```sh
rustup target add aarch64-linux-android armv7-linux-androideabi
cargo build --release --locked --bin storepack-apk
python3 android/build.py
python3 android/test.py
python3 android/test.py --device YOUR_ADB_SERIAL \
    --aar dist/android/storepack-android-0.11.0-preview.1.aar
```

AAR 和 SHA-256 校验文件位于 `dist/android/`。构建脚本同时更新 [demo/libs/](demo/libs/) 中的 AAR 和版本文件。设备测试需要 `ANDROID_HOME`、SDK Platform 和 Build Tools。测试使用 CLI 生成的 O1～O3 分片及 O4 目录和分组，验证经 R8 优化后的接口，覆盖顺序输出、并发定位写入、越界拒绝、单片失败重试和会话重开。

设备测试默认按设备报告的 ABI 顺序选择首个支持的架构。可加 `--abi armeabi-v7a` 或 `--abi arm64-v8a` 指定测试进程，设备须支持对应架构。主机和设备测试均可加 `--large`，逐字节核对文件和流式接口超过 2 GiB 的合成输出，并验证两种定位写入接口能在 2 GiB 以后的偏移还原 O1、O2、O3 分片。运行前请预留至少 2.5 GiB 可用存储。
