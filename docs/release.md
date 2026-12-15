StorePack APK 0.7.0 面向 Android 应用商店的全量分发，支持多线程流式还原、顺序写入和边下载边还原。

同一批 100 款主流应用，相对直接 Zstd 19 的总下载量减少 **8.55%**。下表为每 100 MiB 原 APK 的冷读还原耗时。

| 真机 | 直接 Zstd 19 | StorePack |
| --- | ---: | ---: |
| REDMI K80 Ultra（高端机样本） | 149.48 ms | 261.35 ms |
| 一加 6T（低端机样本） | 379.36 ms | 618.34 ms |

[更新日志](https://github.com/zzjzzj1/storepack-apk/blob/android-sdk-v0.7.0/CHANGELOG.md) · [双机基准](https://github.com/zzjzzj1/storepack-apk/blob/android-sdk-v0.7.0/README.md#真机基准) · [命令行与商店接入](https://github.com/zzjzzj1/storepack-apk/blob/android-sdk-v0.7.0/README.md#快速开始)

下载对应平台的 CLI 归档，使用 `SHA256SUMS` 核对文件。解压后运行 `./storepack-apk --help`。支持 Linux x86-64、Linux ARM64、macOS 通用二进制和 Android arm64-v8a。

## Android SDK

[下载 AAR](https://github.com/zzjzzj1/storepack-apk/releases/download/v0.7.0/storepack-android-0.7.0.aar) · [SHA-256](https://github.com/zzjzzj1/storepack-apk/releases/download/v0.7.0/storepack-android-0.7.0.aar.sha256) · [接入文档](https://github.com/zzjzzj1/storepack-apk/tree/android-sdk-v0.7.0/android) · [Demo 源码](https://github.com/zzjzzj1/storepack-apk/tree/android-sdk-v0.7.0/android/demo)

Android 7.0 及以上的 `armeabi-v7a` 和 `arm64-v8a` 应用可直接引入同一个 AAR。支持多线程文件还原，也可边下载边还原，按序写入安装会话。
