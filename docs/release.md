StorePack APK 0.9.0 支持 O3 分组压缩和 O2 大条目帧内并行还原。服务端使用 CLI 打包，Android 客户端通过同一套文件、流式和分段接口还原签名 APK。

## O3 下载大小

在 100 款主流应用上，O3 相比直接 Zstd 19，原签名包总下载量减少 **21.07%**，DEX/SO 免压缩模拟包减少 **14.31%**。两组共 200 份 O3 包均在 Mac 上还原并与各自的输入 APK 逐字节比对通过。模拟包仅用于测量，不用于安装。

| 分发方式 | 原签名包 | 较 Zstd 19 降幅 | DEX/SO 免压缩模拟包 | 较 Zstd 19 降幅 |
| --- | ---: | ---: | ---: | ---: |
| 原 APK | 15.80 GiB | — | 33.27 GiB | — |
| 直接 Zstd 19 | 14.76 GiB | — | 12.95 GiB | — |
| O1 | 13.49 GiB | 8.55% | 12.80 GiB | 1.15% |
| O2 | 12.32 GiB | 16.52% | 11.55 GiB | 10.80% |
| **O3** | 11.65 GiB | 21.07% | 11.10 GiB | 14.31% |

| 输入 | O2 较 O1 降幅 | O3 较 O2 降幅 | O3 比 O2 每款平均少传 | O3 小于 O2 |
| --- | ---: | ---: | ---: | ---: |
| 原签名包 | 8.72% | **5.44%** | 6.86 MiB | 100/100 |
| DEX/SO 免压缩模拟包 | 9.76% | **3.93%** | 4.65 MiB | 100/100 |

100 款原签名包的 O1、O2、O3 均小于直接 Zstd 19。DEX/SO 免压缩模拟包中，O1、O2、O3 分别有 90、98、100 款小于直接 Zstd 19。

降幅按同组总字节数计算。O1、O2 使用 Zstd 19，O3 使用 Zstd 22，按 128 MiB 的 APK 输出目标分组。差异包含压缩级别、分组和预测器选择的共同影响。

[逐应用结果](https://github.com/zzjzzj1/storepack-apk/blob/v0.9.0/benchmarks/android/sizes.md) · [原始字节数](https://github.com/zzjzzj1/storepack-apk/blob/v0.9.0/benchmarks/android/o3/sizes.csv) · [测试口径](https://github.com/zzjzzj1/storepack-apk/tree/v0.9.0/benchmarks/android)

## 压缩与还原

- **[O3 分组压缩](https://github.com/zzjzzj1/storepack-apk/blob/v0.9.0/docs/o3.md)** 按原 APK 顺序组合记录，在帧内共享 Zstd 历史。需要重建原 DEFLATE 流的 DEX 和 ARM64 SO 可使用经典预测或上下文预测。使用 `split --parts auto` 将每个外层帧独立下发，支持按片重试。
- **[O2 大条目帧内并行](https://github.com/zzjzzj1/storepack-apk/blob/v0.9.0/docs/o2.md#大文件与流式还原)** 顺序解开外层 Zstd，多个工作线程并行还原大 DEX 和 SO 的内部记录。文件接口按偏移写入，流式接口按序交付。已有 O2 包无需重新制作。
- **[缓存续传](https://github.com/zzjzzj1/storepack-apk/blob/v0.9.0/android/README.md#断网后复用本地缓存)** 下载器可以将本地分片前缀和 HTTP 后缀拼成连续输入流，从当前片开头重放，跳过已完成并验证的分片。

## Android SDK

[下载 AAR](https://github.com/zzjzzj1/storepack-apk/releases/download/v0.9.0/storepack-android-0.9.0.aar) · [SHA-256 文件](https://github.com/zzjzzj1/storepack-apk/releases/download/v0.9.0/storepack-android-0.9.0.aar.sha256) · [接入文档](https://github.com/zzjzzj1/storepack-apk/blob/v0.9.0/android/README.md) · [续传示例](https://github.com/zzjzzj1/storepack-apk/blob/v0.9.0/android/examples/ResumePart.java) · [Demo](https://github.com/zzjzzj1/storepack-apk/tree/v0.9.0/android/demo)

AAR SHA-256 `2f0a6910a46c1dc01eeaba5f483ff67fc76e813d48b9517381498120cf5bceb1`

支持 Android 7.0 及以上的 `armeabi-v7a` 和 `arm64-v8a`。SDK 自动识别 O1、O2 和 O3。默认 4 个工作线程，O1、O2 结构化帧和 O3 的自动缓冲预算分别为 40、100、133 MiB，按需分配。商店应按客户端能力下发 O3。

## 命令行工具

```sh
set -e
./storepack-apk pack app.apk app.apkr -O3
./storepack-apk restore app.apkr restored.apk
cmp app.apk restored.apk
./storepack-apk split app.apkr parts --parts auto
```

[Linux x86-64](https://github.com/zzjzzj1/storepack-apk/releases/download/v0.9.0/storepack-apk-v0.9.0-linux-x86_64.tar.gz) · [Linux ARM64](https://github.com/zzjzzj1/storepack-apk/releases/download/v0.9.0/storepack-apk-v0.9.0-linux-arm64.tar.gz) · [macOS 通用版](https://github.com/zzjzzj1/storepack-apk/releases/download/v0.9.0/storepack-apk-v0.9.0-macos-universal.tar.gz) · [Android arm64-v8a](https://github.com/zzjzzj1/storepack-apk/releases/download/v0.9.0/storepack-apk-v0.9.0-android-arm64-v8a.tar.gz)

[全部附件校验值](https://github.com/zzjzzj1/storepack-apk/releases/download/v0.9.0/SHA256SUMS) · [命令行用法](https://github.com/zzjzzj1/storepack-apk/blob/v0.9.0/README.md#快速开始) · [分片清单](https://github.com/zzjzzj1/storepack-apk/blob/v0.9.0/README.md#服务端分片下载) · [公开语料验证](https://github.com/zzjzzj1/storepack-apk/tree/v0.9.0/tests/deflate)
