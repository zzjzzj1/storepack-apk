# Android 顺序流还原基准

2026 年 12 月 11 日，选取 **20 款 TOP 主流 Android 应用**，涵盖抖音、微信、支付宝、淘宝等。每款取一份完整、已签名的 base APK，比较 StorePack 0.4.0、0.5.0 和直接 Zstd，并补测微软 preflate-rs。分发大小、还原耗时和资源占用均取自这组应用。preflate-rs 的三方对照采用共同成功的 15 款。每款应用可展开查看热读、CPU、含刷盘耗时和版本回归。[逐应用结果](three-way.md#逐应用结果) · [首页总览](../../README.md#真机基准)

## 实验条件

| 项目 | 本轮配置 |
| --- | --- |
| 真机 | REDMI K80 Ultra，Android 17，MediaTek MT6991，8 个逻辑核，arm64-v8a |
| 服务端输入 | 各方案复用各自已生成的等级 19 分发文件，记录实测字节数及摘要。两版 StorePack 使用相同签名原包，0.5.0 采用默认分块 |
| 直接 Zstd | Zstd 1.5.7，整个 APK 一个带校验和的帧。客户端单线程，调用原生 `ZSTD_decompressStream` |
| StorePack 0.4.0 | 从 `v0.4.0` 标签构建共享库，顺序流回调，显式 4 个工作线程、32 MiB 共享预算，v4 分发包 |
| StorePack 0.5.0 | 同一测量程序加载新版共享库，同一顺序流回调，线程和预算均传 0，实际默认 4 个工作线程、40 MiB。9 份 v5、11 份 v4 |
| I/O | 手机本地文件顺序读入，顺序写入新 APK，三个方案使用相同的读写回调。每次启动单独的解码进程 |
| 缓存控制 | 三份输入各自使用独立文件。先同步输入，再对当次文件使用 `POSIX_FADV_DONTNEED` 或完整预读。每次均用 `mincore` 确认输入驻留页数为 0 或全部。冷、热指该输入的文件页缓存 |
| 设备状态 | 逐应用采集 Perfetto，每轮开始及样本末尾读取 Android thermal status 和电池温度。仅接受八次热状态采样均为 0 的完整样本 |
| 比对 | 三份分发文件在主机和手机上核对摘要。解码后每次用手机上的 `cmp` 逐字节对照同版本签名 APK |

19 款直接使用已安装的 base APK 作参考。哔哩哔哩沿用基准中留存的 9.22.0 签名包，在同一台手机上还原并比对。

同一款应用下，每种缓存预热三种方案各一次，然后冷、热各正式测六轮。每轮将相同缓存的三个方案相邻运行。六轮覆盖三种方案的全部六种排列，每个方案在第一、第二、第三位各出现两次。冷、热两组每轮交换先后。每款应用使用固定种子生成自己的顺序。总计 **720 次正式还原、120 次预热、840 次逐字节对比**。顺序流的缓存、耗时、内存与 CPU 均来自同一次还原。[轮换和驱动程序](three_way.py) · [手机端执行脚本](run-three-way.sh)

`restore_ms` 使用手机单调时钟，从打开输入和输出，到写完最后一个字节。另记首次写入时间 `first_write_ms`，以及包含 `fdatasync` 和关闭文件的 `synced_ms`。USB 传输、进程启动、缓存准备和比对均在还原计时之外。RSS 取每次解码进程的内核高水位 `ru_maxrss`。峰值 CPU 将还原区间内进程所有线程的调度时间相加，取任意连续 20 ms 的最大占用，100% 表示占满一个逻辑核。StorePack 的调用线程可与工作线程同时运行。[测量程序](phone_bench.c) · [CPU 计算](profile_metrics.py)

逐应用报告计算配对耗时差时，在相同缓存条件下，用 StorePack 每轮的耗时减去直接 Zstd 同轮的耗时，先对六轮取中位数，再对各款应用取中位数，每款权重相同。

「每 100 MiB 原包」按对应表格中同一组应用的总量折算。下载量等于分发文件总 MiB 除以原包总 MiB 再乘 100。冷读还原先取各应用的六轮耗时中位数，再将这些耗时求和，除以原包总 MiB 后乘 100。preflate-rs 的代表耗时取单次实测。

### 微软 preflate-rs 补测

在同一台设备上用同一批 APK 补测 preflate-rs 0.8.0，保留原三种方案的测量记录。使用上游容器和默认格式特性，包括 WebP 和 Lepton JPEG，内置 Zstd 1.5.7 设为 19 级。服务端关闭计算预算，累计明文上限设为 `u64::MAX`，保留默认的逐流重建验证。整文件输入编码失败时，再用上游支持的缓冲文件读取方式尝试编码。两种方式均失败的样本在表中标为「编码失败」。[上游版本及容器实现](https://github.com/microsoft/preflate-rs/tree/4c1c8332eac4dd2b19fbd083907cab080cb017de/container/src)

每份成功生成的分发包只取一次冷读。手机原生还原器顺序读写文件，使用 128 KiB 输入和输出缓冲区，记录写完 APK、同步落盘的耗时和进程峰值 RSS，并用 `cmp` 校验完整输出。抖音沿用前次已通过比对的第一轮正式冷读。CPU 峰值采用同一 20 ms 滑动窗口，15 款成功样本中有 13 款具备完整 CPU 调度记录。缺少采样的单元格用「—」表示。[单次测量记录](preflate-once.json) · [CPU 调度区间](preflate-once-cpu-slices.json.gz) · [抖音原始轮次](douyin-preflate.json)

## 复算公开结果

`three-way.json` 包含每个 APK 的版本、摘要和三种分发大小，解码器构建标识，以及每个正式和预热轮次的执行位置、计时、输入页驻留数和内存。CPU 另附每次正式还原中的线程、CPU 编号、相对开始时间和执行时长，单位为纳秒。以下命令也会检查缓存条件、每次输出的比对结果及全部轮换顺序。[逐轮 JSON](three-way.json) · [CPU 调度区间](three-way-cpu-slices.json.gz)

```sh
python3 benchmarks/android/report.py --check README.md --verify-cpu
```

更新数据后，运行 `python3 benchmarks/android/report.py --write README.md` 可同时生成首页总览和逐应用报告。覆盖全部固定样本的方案进入固定样本表。只覆盖一部分的方案在共同成功的相同 APK 上与直接 Zstd 和 StorePack 对照，单款补测只进入对应应用的明细。

## 用自己的 APK 重测

从仓库根目录操作。需要 Zstd 1.5.7 CLI、ARM64 Android NDK 工具链、ADB 设备和 Perfetto 的 `trace_processor_shell`。按主 README 的说明设置 Android 编译器、链接器和页对齐参数，再准备两个版本的编码器和手机端共享库。[Android 构建](../../README.md#从源码构建)

```sh
mkdir -p target
work=$(mktemp -d "$PWD/target/android-three-way.XXXXXXXX")
mkdir -p "$work/src04" "$work/lib04" "$work/lib05"
git archive v0.4.0 | tar -x -C "$work/src04"
cargo build --manifest-path "$work/src04/Cargo.toml" --target-dir "$work/target04" \
  --locked --release --bin storepack-apk
cargo build --manifest-path "$work/src04/Cargo.toml" --target-dir "$work/target04" \
  --locked --release --target aarch64-linux-android --lib
cargo build --release --locked --bin storepack-apk
cargo build --release --locked --target aarch64-linux-android --lib
android_lib=target/aarch64-linux-android/release
cp "$work/target04/aarch64-linux-android/release/libapk_replay.so" "$work/lib04/"
cp "$android_lib/libapk_replay.so" "$work/lib05/"

zstd_src=$(cargo metadata --locked --format-version 1 | python3 -c 'import json,sys,pathlib; print(next(pathlib.Path(p["manifest_path"]).parent for p in json.load(sys.stdin)["packages"] if p["name"]=="zstd-sys"))')
zstd_a=$(find "$android_lib/build" -path '*/out/libzstd.a' -print -quit)
"$CC_aarch64_linux_android" -O3 -DAPK_BENCH_PROFILE -DAPK_BENCH_STREAM_ONLY \
  -Iinclude -I"$zstd_src/zstd/lib" benchmarks/android/phone_bench.c \
  -L"$work/lib05" -lapk_replay "$zstd_a" -o "$work/bench"
"$CC_aarch64_linux_android" -O2 benchmarks/android/sync_inputs.c -o "$work/sync-inputs"
```

以当前目录的 `app.apk` 为例。清单中的相对路径从清单所在目录解析，将示例名称、包名和版本替换为实测 APK 的信息。每加入一款应用，向数组追加一条记录，并为该应用指定不同的文件名和 `id`。清单中标为 `"headline": false` 的条目会在采集和生成报告时跳过。若手机已安装完全相同的签名 base APK，执行器直接用它作参考，否则使用上传的原包。

```sh
cp app.apk "$work/source.apk"
"$work/target04/release/storepack-apk" pack "$work/source.apk" "$work/old.apkr" --level 19
target/release/storepack-apk pack "$work/source.apk" "$work/new.apkr" --level 19
zstd -T1 -19 --check "$work/source.apk" -o "$work/direct.zst"

cat > "$work/manifest.json" <<'JSON'
[{
  "id": "app-01", "name": "示例", "package": "com.example.app", "version": "1.0",
  "headline": true, "source": "source.apk",
  "sp04": "old.apkr", "sp05": "new.apkr", "zstd": "direct.zst"
}]
JSON
python3 benchmarks/android/three_way.py "$work/manifest.json" "$work" \
  --serial "$(adb get-serialno)" --processor "$(command -v trace_processor_shell)"
python3 benchmarks/android/report.py --data "$work/three-way.json" --verify-cpu
```

运行中的每次还原都会打印到终端并追加到工作目录的 `progress.log`。设备断开后，可在相同工作目录用原命令续跑，同一款应用通过完整测量后才计入结果。也可以从该目录已经核验的逐应用数据重新生成汇总。

```sh
python3 benchmarks/android/three_way.py "$work/manifest.json" "$work" --collect-only
```

0.4.0 首版发布时的测量另存于历史记录。早期文件接口调度及 STORED 分包实验使用各自标明的工作线程和内存预算。[0.4.0 历史轮次](results.json) · [分包回归](stored-regression.md) · [文件调度回归](frame-scheduling.md)
