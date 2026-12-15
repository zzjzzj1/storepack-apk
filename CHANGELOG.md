# 更新日志

## [Android SDK 0.7.0](https://github.com/zzjzzj1/storepack-apk/tree/android-sdk-v0.7.0/android) · 2026-12-15

- Android AAR 支持 `armeabi-v7a` 和 `arm64-v8a`，最低 Android 7.0。可配置工作线程数、分包缓冲预算和 APK 输出上限。
- `restoreFile` 还原到本地文件，`restore` 可将下载流直接写入安装会话。
- 提供可独立构建的 Android Demo，支持与 zstd-jni 交错测试并逐字节比对结果。

## [0.7.0](https://github.com/zzjzzj1/storepack-apk/releases/tag/v0.7.0) · 2026-12-14

- 客户端直接处理匹配前恰有两个字面量的情况。连续字面量按四个一组拼接 Huffman 码，未满一组的部分逐个写回。
- 匹配距离通过前导零计数、移位和掩码计算符号与附加位。服务端打包逻辑、APKR 格式以及 Rust 和 C 接口保持兼容。
- 增加全部合法距离、不同位偏移与字面量分列布局的回归测试。部分截断输入的错误文本可能变化，错误类别仍为 `InvalidData`。
- Android 基准覆盖高低两档设备上的 100 款应用。公开数据对照直接 Zstd 19，逐轮记录包含进程累计 CPU 时间。

## [0.6.0](https://github.com/zzjzzj1/storepack-apk/releases/tag/v0.6.0) · 2026-12-12

- 批量读取距离标签，复用 Huffman 长度编码，将最后一个字面量和随后的匹配合并写入。
- Android 基准扩展到 100 款应用，并加入 74 个公开 DEFLATE 验证样本。

## [0.5.0](https://github.com/zzjzzj1/storepack-apk/releases/tag/v0.5.0) · 2026-12-11

- 支持按原字节顺序处理大型 STORED 条目，提供 32 MiB 分帧和整条目单帧两种模式。
- 客户端默认使用 4 个工作线程和 40 MiB 在途缓冲。流式还原按帧回收预算，本地文件支持按偏移并行写入。
- 引入 APKRPL05，增加 Rust 文件还原和 C 文件描述符接口。

## [0.4.0](https://github.com/zzjzzj1/storepack-apk/releases/tag/v0.4.0) · 2026-12-10

- 首次公开发布。打包器输出 APKRPL04，客户端支持多线程顺序流式还原。
- 提供 Linux、macOS 和 Android 命令行工具，采用 MIT 许可证。
