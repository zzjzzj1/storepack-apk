StorePack APK 面向 Android 应用商店的全量分发。服务端压缩已签名的 APK，Android 客户端支持文件还原、顺序流式写入和分段还原。

## 选择打包模式

- **O1** 保留 DEFLATE 的 LZ77 匹配决策，适合保留现有下载链路的商店。
- **[O2](https://github.com/zzjzzj1/storepack-apk/tree/v0.10.0/docs/o2.md)** 利用 [DEX 和 ARM64 SO 的文件结构](https://github.com/zzjzzj1/storepack-apk/tree/v0.10.0/docs/structured-transforms.md) 压缩代码条目。需要更细的分片、较低的分包预算或更短的本地还原时间时，可优先评估 O2。
- **[O3](https://github.com/zzjzzj1/storepack-apk/tree/v0.10.0/docs/o3.md)** 适合优先减少下载量的商店。**DEX 和 SO 均以 ZIP STORED 保存时，推荐 O3。** 相邻记录共享 Zstd 窗口，客户端无需重建这些条目的 DEFLATE 流。支持分片的下载器可边下载边还原。

## 100 款应用的下载量

与直接 Zstd 19 相比，原签名包总下载量在 O1、O2、O3 下分别减少 **8.55%**、**17.74%**、**22.48%**。在 DEX/SO 免压缩模拟包上，O3 比直接 Zstd 19 少传 **15.79%**，比 O2 少传 **3.91%**。

[逐应用包体](https://github.com/zzjzzj1/storepack-apk/tree/v0.10.0/benchmarks/android/sizes.md) · [20 款应用在三台 Android 真机上的热读耗时](https://github.com/zzjzzj1/storepack-apk/tree/v0.10.0/benchmarks/android)

## 下载

| 平台 | 文件 |
| --- | --- |
| Linux x86-64 | [storepack-apk-v0.10.0-linux-x86_64.tar.gz](https://github.com/zzjzzj1/storepack-apk/releases/download/v0.10.0/storepack-apk-v0.10.0-linux-x86_64.tar.gz) |
| Linux ARM64 | [storepack-apk-v0.10.0-linux-arm64.tar.gz](https://github.com/zzjzzj1/storepack-apk/releases/download/v0.10.0/storepack-apk-v0.10.0-linux-arm64.tar.gz) |
| macOS Apple 芯片和 Intel | [storepack-apk-v0.10.0-macos-universal.tar.gz](https://github.com/zzjzzj1/storepack-apk/releases/download/v0.10.0/storepack-apk-v0.10.0-macos-universal.tar.gz) |
| Android ARM64 命令行 | [storepack-apk-v0.10.0-android-arm64-v8a.tar.gz](https://github.com/zzjzzj1/storepack-apk/releases/download/v0.10.0/storepack-apk-v0.10.0-android-arm64-v8a.tar.gz) |
| Android SDK · armeabi-v7a、arm64-v8a | [storepack-android-0.10.0.aar](https://github.com/zzjzzj1/storepack-apk/releases/download/v0.10.0/storepack-android-0.10.0.aar) |

[全部文件校验值](https://github.com/zzjzzj1/storepack-apk/releases/download/v0.10.0/SHA256SUMS) · [AAR 校验值](https://github.com/zzjzzj1/storepack-apk/releases/download/v0.10.0/storepack-android-0.10.0.aar.sha256)

AAR SHA-256 `9d36acdd2d86066b02f394f2c3582d726e905a5e073fa7e49abe19d28543e11f`

## 快速验证

```sh
./storepack-apk pack base.apk release-o3.apkr -O3
./storepack-apk restore release-o3.apkr release-checked.apk
cmp base.apk release-checked.apk
```

[命令行用法](https://github.com/zzjzzj1/storepack-apk/tree/v0.10.0#快速开始) · [Android SDK 接入](https://github.com/zzjzzj1/storepack-apk/tree/v0.10.0/android) · [边下载边还原和断点续传](https://github.com/zzjzzj1/storepack-apk/tree/v0.10.0/android#断网后复用本地缓存)
