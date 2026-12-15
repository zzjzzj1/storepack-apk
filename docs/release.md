StorePack APK 0.7.1 面向 Android 应用商店的全量分发。服务端缩小下载包，客户端多线程还原，可直接写入安装会话。还原结果与原签名 APK 逐字节一致。

在 [**100 款主流应用**](https://github.com/zzjzzj1/storepack-apk/tree/v0.7.1/benchmarks/android/sizes.md) 上，总下载量比原 APK 少 **14.58%**，比直接 Zstd 19 少 **8.55%**。

## Android SDK

[下载 AAR](https://github.com/zzjzzj1/storepack-apk/releases/download/v0.7.1/storepack-android-0.7.1.aar) · [SHA-256](https://github.com/zzjzzj1/storepack-apk/releases/download/v0.7.1/storepack-android-0.7.1.aar.sha256) · [接入文档](https://github.com/zzjzzj1/storepack-apk/tree/v0.7.1/android) · [Demo 源码](https://github.com/zzjzzj1/storepack-apk/tree/v0.7.1/android/demo)

同一个 AAR 支持 Android 7.0 及以上的 `armeabi-v7a` 和 `arm64-v8a`。

- `restoreFile` 将本地 APKR 并行还原到新文件，可供厂商安装器直接使用。
- `restore` 从输入流读取 APKR，按序写入输出流，支持边下载边还原。

默认使用 4 个工作线程和 40 MiB 共享分包缓冲预算。最低预算为 25 MiB，进程内存还包括 Zstd 上下文和线程栈等开销。

## 命令行工具

选择对应平台的压缩包，解压后运行 `./storepack-apk --help`。CLI 生成的 APKR 可直接交给 Android SDK 还原。

[Linux x86-64](https://github.com/zzjzzj1/storepack-apk/releases/download/v0.7.1/storepack-apk-v0.7.1-linux-x86_64.tar.gz) · [Linux ARM64](https://github.com/zzjzzj1/storepack-apk/releases/download/v0.7.1/storepack-apk-v0.7.1-linux-arm64.tar.gz) · [macOS 通用版](https://github.com/zzjzzj1/storepack-apk/releases/download/v0.7.1/storepack-apk-v0.7.1-macos-universal.tar.gz) · [Android arm64-v8a](https://github.com/zzjzzj1/storepack-apk/releases/download/v0.7.1/storepack-apk-v0.7.1-android-arm64-v8a.tar.gz)

[全部附件校验值](https://github.com/zzjzzj1/storepack-apk/releases/download/v0.7.1/SHA256SUMS) · [命令行用法](https://github.com/zzjzzj1/storepack-apk/blob/v0.7.1/README.md#快速开始) · [算法与文件格式](https://github.com/zzjzzj1/storepack-apk/blob/v0.7.1/README.md#算法与文件格式) · [双机基准](https://github.com/zzjzzj1/storepack-apk/blob/main/README.md#真机基准)
