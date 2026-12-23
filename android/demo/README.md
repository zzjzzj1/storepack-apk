# StorePack Demo

使用同一份 APK 在手机上对比 StorePack AAR 和 [zstd-jni](https://github.com/luben/zstd-jni) 的下载大小与还原耗时。默认测试 **1 轮，无预热**。Demo 使用系统文件选择器，无需全盘访问权限，不联网，不自动安装还原出的 APK。

## 构建与安装

用 Android Studio 打开 `android/demo` 目录，Gradle JDK 选择 **JDK 17**。项目通过 [build.gradle](build.gradle) 直接引入 [libs/](libs/) 中的 AAR，整个 Demo 目录可以单独使用。构建环境为 Gradle 8.14.3、AGP 8.12.3、Android SDK Platform 36 和 Build Tools 37.0.0。

在 macOS 或 Linux 上设置 `ANDROID_HOME`，从仓库根目录构建并安装开启 R8 优化的 Release 包。Demo 随附的 [预览 AAR](libs/storepack-android-0.11.0-preview.1.aar) 支持 O1、[O2](../../docs/o2.md)、[O3](../../docs/o3.md) 和 [O4](../../docs/o4.md)。

```sh
python3 android/demo/release.py
adb install -r dist/android/storepack-demo-0.11.0-preview.1-release.apk
```

单独复制 Demo 后，在 Demo 目录执行 `python3 release.py`，安装包输出到 `build/dist/`。脚本使用 `~/.android/storepack-demo/` 中的本机测试签名。覆盖安装时需要使用相同的签名，请勿分发私钥。

## 在手机上测试

支持 Android 7.0 及以上的 `armeabi-v7a` 和 `arm64-v8a`。请使用 Release 包测量耗时。

1. 点「选择测试文件」。选择 `.apkr` 测试 StorePack，选择 `.zst` 测试 Zstd JNI。对比同一 APK 的两种压缩包时，长按第一个文件再点选另一个文件即可同时导入，也可以分两次选择。
2. 选择 StorePack 的「文件」或「流式」还原。默认 4 个工作线程、自动分包预算和 4 GiB 输出上限。自动预算为 O1 40 MiB、O2 结构化分包 100 MiB、O3 分组帧 133 MiB、O4 分组 178 MiB。O4 最低 46 MiB。建议保留自动预算，固定预算过低会导致还原失败。点预算可输入固定值（最低 25 MiB）或恢复「自动」。输出上限对两个解码器都生效。32 位进程中 StorePack 最多输出 4 GiB 减 1 字节。
3. 点「开始还原」或「开始对比」。测试过程中可请求停止，已进入的阻塞式还原会先完成。
4. 点结果卡片查看实际执行顺序、每一轮耗时和 APK 大小。「导出 APK」可以将结果另存到自选位置。双包模式只在两个输出逐字节相同后提供结果。

**O4 的两种测试路径**都还原到本地文件。「文件」调用 `restoreFile`，可并行解码多个组。「流式」调用 `restoreToFile`，用单路本地输入模拟一条响应流，按目标位置写入 APK。Demo 不发起网络请求。多路 HTTP Range 下载和断点恢复可参考 [O4Session 示例](../README.md#o4-分组下载与恢复)。

测试文件可由同一份完整的签名 APK 生成。以下示例在本分支仓库根目录执行。

```sh
cargo build --release --locked --bin storepack-apk
./target/release/storepack-apk pack base.apk demo-o4.apkr -O4
zstd -19 base.apk -o base.apk.zst
adb shell mkdir -p /sdcard/Download/StorePack
adb push demo-o4.apkr base.apk.zst /sdcard/Download/StorePack/
```

## 如何理解结果

- **时间**从打开应用缓存中的本地文件前开始，包含读取、解码、输出和文件关闭。首次调用可能包含 Native 库加载。导入、另存、逐字节比对和额外刷盘在计时范围外。
- **轮次**可选 1、2、4、6。双包模式按 StorePack → Zstd JNI、Zstd JNI → StorePack 的顺序交替。多轮时，每次还原后在计时外同步输出，避免上一轮的写回干扰下一轮。展示所有正式轮次的中位数。
- **缓存**保留系统页缓存。文件选择器可能提供云端或非普通文件，因此导入阶段先分块复制到应用私有缓存。导入和重复读取均可能命中页缓存。
- **吞吐量**按还原后 APK 字节数除以计时时间计算。下载量的变化以 `.zst` 为基准。文件模式反映两套库各自的本地文件路径，O1～O3 流式模式比较 Java 顺序流，O4 流式模式使用顺序输入和定位写入。
- **对照实现**使用 [luben/zstd-jni](https://github.com/luben/zstd-jni) 的 `com.github.luben:zstd-jni:1.5.7-12@aar`，通过 `ZstdInputStreamNoFinalizer` 单流解码，使用 128 KiB 输出缓冲。此依赖只存在于 Demo。两套实现底层使用的 Zstd 都是 1.5.7。
- **空间**双包模式需要容纳两份输入副本和两份还原输出。每次比较结束只保留一份结果供导出。重新选择输入、修改参数或退出前，请先导出需要保留的结果。原始输入文件保持不变。
