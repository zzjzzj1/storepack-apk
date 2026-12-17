StorePack APK 0.8.0 面向 Android 应用商店的全量分发。服务端可选 O1 或 O2，客户端可边下载边还原，输出与原签名 APK 逐字节一致。

## O2 的压缩效果

在同一批 100 款主流应用的原签名包上，O2 比直接 Zstd 19 少传 **16.52%**，比 O1 少传 **8.72%**。将 DEX 和 SO 改为 ZIP STORED 后，O2 相对该组自己的 Zstd 基准少传 **10.80%**。模拟包只用于测试，不用于安装。

| 输入 | 原 APK | 直接 Zstd 19 | O1 | O2 | O2 比 O1 少传 |
| --- | ---: | ---: | ---: | ---: | ---: |
| 原签名包 | 15.80 GiB | 14.76 GiB | 13.49 GiB（**8.55%**） | 12.32 GiB（**16.52%**） | **8.72%** |
| DEX/SO 免压缩模拟包 | 33.27 GiB | 12.95 GiB | 12.80 GiB（**1.15%**） | 11.55 GiB（**10.80%**） | **9.76%** |

括号内为相对同组直接 Zstd 19 的下载降幅。100 款原签名包的 O1 和 O2 包均小于直接 Zstd。DEX/SO 免压缩模拟包组中，O1 和 O2 分别有 90 款和 98 款小于直接 Zstd。

O2 对 DEX 字符串、索引和指令分列，对 ARM64 SO 归一化分支目标并分离地址和立即数。ZIP DEFLATE 条目需要额外重建压缩流，STORED 条目可直接恢复明文。其他资源沿用 O1。大条目可以在一个 Zstd 帧内逐段还原。

下表按每 100 MiB 还原输出折算冷读耗时，单位为毫秒。三台设备均使用本次发布的 AAR，文件和流式接口各使用 4 个工作线程。

| 输入 | 设备 | 缓存 | Zstd JNI | O2 文件 | O2 流式 |
| --- | --- | --- | ---: | ---: | ---: |
| 原签名包 | REDMI K80 Ultra | 冷读 | 149 | 780 | 1,529 |
| 原签名包 | vivo S15 Pro | 冷读 | 236 | 1,099 | 2,034 |
| 原签名包 | 一加 6T | 冷读 | 410 | 1,487 | 2,879 |
| DEX/SO 免压缩模拟包 | REDMI K80 Ultra | 冷读 | 246 | 126 | 282 |
| DEX/SO 免压缩模拟包 | vivo S15 Pro | 冷读 | 390 | 214 | 422 |
| DEX/SO 免压缩模拟包 | 一加 6T | 冷读 | 706 | 490 | 789 |

**DEX 已免压缩的应用，建议优先使用 O2。** 本组模拟包同时将 DEX 和 SO 设为 ZIP STORED，可跳过这两类条目的 DEFLATE 重建。与同组 Zstd JNI 的冷读耗时相比，REDMI K80 Ultra 的文件还原耗时缩短 48.6%，流式还原耗时增加 14.6%。vivo S15 Pro 的文件还原耗时缩短 45.2%，流式还原耗时增加 8.2%。一加 6T 的文件还原耗时缩短 30.6%，流式还原耗时增加 11.8%。若只有 DEX 免压缩，仍需考虑 SO 的重建耗时。

[O2 原理与开源参考](https://github.com/zzjzzj1/storepack-apk/blob/v0.8.0/docs/o2.md) · [下载量明细](https://github.com/zzjzzj1/storepack-apk/blob/v0.8.0/benchmarks/android/sizes.md) · [O1 和 O2 真机耗时](https://github.com/zzjzzj1/storepack-apk#真机基准) · [测试方法](https://github.com/zzjzzj1/storepack-apk/tree/main/benchmarks/android)

**增量内存测试中。**

## Android SDK 与分段还原

[下载 AAR](https://github.com/zzjzzj1/storepack-apk/releases/download/v0.8.0/storepack-android-0.8.0.aar) · [SHA-256](https://github.com/zzjzzj1/storepack-apk/releases/download/v0.8.0/storepack-android-0.8.0.aar.sha256) · [接入文档](https://github.com/zzjzzj1/storepack-apk/tree/v0.8.0/android) · [Demo 源码](https://github.com/zzjzzj1/storepack-apk/tree/v0.8.0/android/demo)

同一份 AAR 支持 Android 7.0 及以上的 `armeabi-v7a` 和 `arm64-v8a`。

- **整包下载。** 希望保留现有下载链路的商店可选 O1。DEX 已免压缩时建议直接选 O2。下载完成后，用 `restoreFile` 还原为本地文件，或用 `restore` 写入安装会话。
- **O2 推荐[分片下载，边下载边还原](https://github.com/zzjzzj1/storepack-apk/blob/v0.8.0/README.md#3-分段还原)**，尤其适合仍需重建 DEFLATE 压缩流的应用。服务端用 `split` 生成独立分片和 `manifest.json`。客户端将每片的网络响应流交给 `restoreSegment(input, workingApk, part.apkOffset)`，各片可并发写入，失败时单独重试。

默认使用 4 个工作线程。在途分包预算从 40 MiB 开始，遇到首个结构化分包后提高至 100 MiB。显式指定的预算优先，最低为 25 MiB。该预算不等于进程峰值 RSS。

## 命令行工具

```sh
./storepack-apk pack app.apk app.apkr -O2 --level 19
./storepack-apk restore app.apkr restored.apk
cmp app.apk restored.apk
```

[Linux x86-64](https://github.com/zzjzzj1/storepack-apk/releases/download/v0.8.0/storepack-apk-v0.8.0-linux-x86_64.tar.gz) · [Linux ARM64](https://github.com/zzjzzj1/storepack-apk/releases/download/v0.8.0/storepack-apk-v0.8.0-linux-arm64.tar.gz) · [macOS 通用版](https://github.com/zzjzzj1/storepack-apk/releases/download/v0.8.0/storepack-apk-v0.8.0-macos-universal.tar.gz) · [Android arm64-v8a](https://github.com/zzjzzj1/storepack-apk/releases/download/v0.8.0/storepack-apk-v0.8.0-android-arm64-v8a.tar.gz)

[全部附件校验值](https://github.com/zzjzzj1/storepack-apk/releases/download/v0.8.0/SHA256SUMS) · [命令行用法](https://github.com/zzjzzj1/storepack-apk/blob/v0.8.0/README.md#快速开始) · [分片清单](https://github.com/zzjzzj1/storepack-apk/blob/v0.8.0/README.md#服务端分片下载) · [公开语料验证](https://github.com/zzjzzj1/storepack-apk/tree/v0.8.0/tests/deflate)
