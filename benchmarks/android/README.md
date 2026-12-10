# Android 还原基准

测试目标是衡量一次完整安装包分发所需的下载字节数、手机端还原耗时和解码进程资源。公开样本为同一批测量中与事先列入清单的 Android 包名完全匹配的 20 款。每款只计一个签名 base APK，两种编码器使用同一份输入。应用名称和版本标识实测样本，基准数据包仅含测量记录。

[测试表](../../README.md#真机基准) · [正式轮次 JSON](results.json) · [CPU 调度区间](cpu-slices.json.gz)

## 方法

| 项目 | 配置 |
| --- | --- |
| 真机 | REDMI K80 Ultra，Android 17，MediaTek MT6991，8 个逻辑核，arm64-v8a |
| 服务端 | Zstd 1.5.7 等级 19，直接对照为单帧、帧校验开启。StorePack 使用格式 APKRPL04 |
| 客户端 | 直接 Zstd 使用单线程 `ZSTD_decompressStream`。StorePack 使用 C 流接口，4 个工作线程、32 MiB 共享分包预算 |
| 缓存 | 对单个输入文件读取或使用 `POSIX_FADV_DONTNEED`。使用 `mincore` 检查热读驻留率为 100%、冷读为 0% |
| 重复 | 每款每种方法各测冷、热输入，每个配置预热 1 轮、正式 6 轮，轮换顺序；单次只运行一个解码进程 |
| 耗时轮次 | `CLOCK_MONOTONIC` 计量打开输入输出至完成所有写操作。`synced_ms` 另外包含 `fdatasync` 和关闭文件 |
| 资源轮次 | 同样配置另跑一批。峰值 RSS 取解码进程的 `getrusage(RUSAGE_SELF).ru_maxrss`。CPU 取 Perfetto 调度区间中最忙的连续 20 ms，汇总该进程全部线程 |
| 验证 | 每次均在手机上以 `cmp` 对比原始输入与输出，比较、缓存准备、ADB 传输和进程启动位于计时段外 |

两批各有 480 次正式还原。大小按字节加总后再算节省比例。耗时的增量先在同一应用内计算两组中位数之差，再跨应用取中位数。CPU 的 100% 对应一个逻辑核，线程可能迁移且大小核各计一个核。

## 复算公开数据

```sh
python3 benchmarks/android/report.py
python3 benchmarks/android/report.py --check README.md
```

`results.json` 中 `timing` 和 `resources` 对应两组独立轮次。`codec` 为 `zstd` 或 `v4`，`round` 为 1 至 6，`first_write_ms`、`restore_ms` 和 `synced_ms` 的单位均为毫秒，`rss_kib` 的单位为 KiB。调度区间的时间以每轮还原开始为零点，线程编号只在当轮有效。以下代码可复算每轮的峰值。

```python
import gzip, json, sys
from pathlib import Path
sys.path.insert(0, "benchmarks/android")
from profile_metrics import occupancy

folder = Path("benchmarks/android")
measurements = json.loads((folder / "results.json").read_text())
apps = {app["package"]: app for app in measurements["applications"]}
with gzip.open(folder / "cpu-slices.json.gz", "rt") as handle:
    traces = json.load(handle)["apps"]
for app in traces:
    saved = {(r["round"], r["cache"], r["codec"]): r for r in apps[app["package"]]["resources"]}
    for t in app["trials"]:
        peak = occupancy(t["slices"], t["duration_ns"])["peak_cpu_pct_20ms"]
        assert abs(peak - saved[t["round"], t["cache"], t["codec"]]["peak_cpu_pct_20ms"]) < 1e-8
```

## 用自己的 APK 重测

准备 `app.apk`、Zstd 1.5.7 CLI、Android NDK 和可通过 ADB 使用的 arm64 设备。从仓库根目录执行。先按主 README 的 Android 构建步骤编译 `libapk_replay.so`，并保留其中设置的 `CC_aarch64_linux_android`。

```sh
cargo build --release --locked --bin storepack-apk
target/release/storepack-apk pack app.apk v4.apkr --level 19
zstd -T1 -19 --check app.apk -o base.apk.zst

android_lib=target/aarch64-linux-android/release
zstd_src=$(cargo metadata --locked --format-version 1 | python3 -c 'import json,sys,pathlib; print(next(pathlib.Path(p["manifest_path"]).parent for p in json.load(sys.stdin)["packages"] if p["name"]=="zstd-sys"))')
zstd_a=$(find "$android_lib/build" -path '*/out/libzstd.a' -print -quit)
mkdir -p target/phone-bench
for name in phone-bench profile-bench; do
  opt=
  if [ "$name" = profile-bench ]; then opt=-DAPK_BENCH_PROFILE; fi
  "$CC_aarch64_linux_android" -O3 $opt -Iinclude -I"$zstd_src/zstd/lib" \
    benchmarks/android/phone_bench.c -L"$android_lib" -lapk_replay "$zstd_a" \
    -o "target/phone-bench/$name"
done
"$CC_aarch64_linux_android" -O2 benchmarks/android/sync_inputs.c -o target/phone-bench/sync-inputs

remote=$(adb shell 'mktemp -d /data/local/tmp/storepack-bench.XXXXXX' | tr -d '\r')
adb shell "mkdir '$remote/app-01'"
adb push app.apk v4.apkr base.apk.zst target/phone-bench/phone-bench \
  target/phone-bench/profile-bench target/phone-bench/sync-inputs \
  "$android_lib/libapk_replay.so" "$remote/app-01/"
adb push benchmarks/android/run-app.sh benchmarks/android/run-resource-suite.sh \
  benchmarks/android/resource-trace.pbtxt "$remote/"
adb shell "chmod 755 '$remote/app-01/'*bench '$remote/app-01/sync-inputs'"
bytes=$(wc -c < app.apk | tr -d ' ')
adb shell "sh '$remote/run-app.sh' '$remote/app-01' '$remote/app-01/app.apk' '$bytes' 0" > timing.log
```

采集 CPU 需要系统提供 Perfetto 调度事件。`run-resource-suite.sh` 读取四列任务清单（样本编号、参考 APK、原大小、轮转偏移），为每个样本分别采集。`profile_metrics.py` 接受 Perfetto 的 `trace_processor_shell`、采集文件、对应日志及三个基准字节数字段。[官方调度事件说明](https://perfetto.dev/docs/data-sources/cpu-scheduling)

```sh
printf '01\t%s\t%s\t0\n' "$remote/app-01/app.apk" "$bytes" > target/phone-bench/jobs.tsv
adb push target/phone-bench/jobs.tsv "$remote/"
adb shell "sh '$remote/run-resource-suite.sh' '$remote' '$remote/jobs.tsv' '$(basename "$remote")'"
adb pull "$remote/app-01/sched.pftrace" target/phone-bench/sched.pftrace
adb pull "$remote/app-01/resource.log" target/phone-bench/resource.log
python3 -c 'import os,json; print(json.dumps({k:os.stat(p).st_size for k,p in [("original_bytes","app.apk"),("zstd_bytes","base.apk.zst"),("v4_bytes","v4.apkr")]}))' > target/phone-bench/sizes.json
python3 benchmarks/android/profile_metrics.py /path/to/trace_processor_shell \
  target/phone-bench/sched.pftrace target/phone-bench/resource.log \
  target/phone-bench/sizes.json target/phone-bench/profile
```
