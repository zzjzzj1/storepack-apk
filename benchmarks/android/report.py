"""Validate interleaved Android SDK measurements and render the current public benchmark."""
import argparse
import csv
import hashlib
import io
import json
import math
import re
import zipfile
from collections import defaultdict
from itertools import permutations
from pathlib import Path
from statistics import median

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
MIB = 1 << 20
REPO = "https://github.com/zzjzzj1/storepack-apk"
CACHES = {"cold": "冷读", "warm": "热读"}
METHODS = {"zstd": "zstd_bytes", "file": "apkr_bytes", "stream": "apkr_bytes"}
CONFIG = json.loads((HERE / "run.json").read_text(encoding="utf-8"))
MANIFEST = (ROOT / "Cargo.toml").read_text(encoding="utf-8")
RELEASE = re.search(r'^version\s*=\s*"([^"]+)"', MANIFEST, re.M).group(1)


def require(condition, message):
    if not condition:
        raise ValueError(message)


def records(filename, digest):
    content = (HERE / filename).read_bytes()
    require(hashlib.sha256(content).hexdigest() == digest, f"Digest mismatch: {filename}")
    return list(csv.DictReader(io.StringIO(content.decode("utf-8"))))


def validate_run(r, app, config):
    method = r["method"]
    n = app[METHODS[method]]
    pages = (n + config["page_size"] - 1) // config["page_size"]
    workers = 1 if method == "zstd" else config["workers"]
    budget = 0 if method == "zstd" else config["budget_mib"]
    context = f"{r['device']}/{app['package']}/{r['round']}/{r['cache']}/{method}"
    require(int(r["input_bytes"]) == n and int(r["output_bytes"]) == app["apk_bytes"]
            and r["byte_compared"] == "True", context)
    require(int(r["threads"]) == workers and int(r["buffer_mib"]) == budget, context)
    require(int(r["total_pages"]) == pages and
            int(r["resident_pages"]) == (0 if r["cache"] == "cold" else pages), context)
    require(r["thermal_start"] == r["thermal_end"] == "0"
            and r["online"] == r["allowed"] == "0-7"
            and all(0 < float(r[k]) < 42 for k in ("battery_c", "end_battery_c"))
            and all(0 < int(r[k]) <= 255 and int(r[k]) & 0xf0
                    for k in ("start_mask", "end_mask")), context)
    elapsed = int(r["boot_end_ns"]) - int(r["boot_start_ns"])
    require(0 < int(r["restore_ns"]) <= elapsed and int(r["peak_rss_kib"]) > 0
            and 0 < int(r["process_cpu_ns"]) <= 8 * elapsed, context)


def measure(rows, app, config):
    """Validate the recorded order before computing medians in nanoseconds."""
    name = app["package"]
    samples = defaultdict(list)
    orders = defaultdict(list)
    width = len(METHODS) * len(CACHES)
    require(len(rows) == config["rounds"] * width, name)
    previous = None
    for index in range(config["rounds"]):
        block = rows[index * width:(index + 1) * width]
        require({int(r["round"]) for r in block} == {index + 1}, name)
        require(block[0]["cache"] != previous, name)
        previous = block[0]["cache"]
        first, second = block[:len(METHODS)], block[len(METHODS):]
        require({first[0]["cache"], second[0]["cache"]} == set(CACHES), name)
        for group in (first, second):
            cache = group[0]["cache"]
            require(all(r["cache"] == cache for r in group), name)
            require([int(r["position"]) for r in group] == [1, 2, 3], name)
            order = tuple(r["method"] for r in group)
            require(set(order) == set(METHODS), name)
            orders[cache].append(order)
            for r in group:
                validate_run(r, app, config)
                samples[cache, r["method"]].append(r)
        require(orders["cold"][-1] == orders["warm"][-1][::-1], name)

    stats = {}
    for cache in CACHES:
        require(sorted(orders[cache]) == sorted(permutations(METHODS)), name)
        for method in METHODS:
            runs = samples[cache, method]
            require(len(runs) == config["rounds"], name)
            times = [int(r["restore_ns"]) for r in runs]
            peaks = [int(r["peak_rss_kib"]) for r in runs]
            stats[cache, method] = (median(times) / 1_000_000, median(peaks), max(peaks))
    return stats


def load():
    cfg = CONFIG
    require(set(cfg["devices"]) == {"redmi", "oneplus"}, "Wrong benchmark devices")
    require(cfg["methods"] == {"zstd": "ZstdInputStreamNoFinalizer",
                               "file": "StorePack.restoreFile", "stream": "StorePack.restore"},
            "Unexpected decoder methods")
    require((cfg["zstd"], cfg["zstd_jni"], cfg["level"], cfg["workers"], cfg["budget_mib"],
             cfg["rounds"], cfg["page_size"], cfg["runner"]) ==
            ("1.5.7", "1.5.7-12", 19, 4, 40, 6, 4096, "app_process64"),
            "Unexpected benchmark parameters")
    demo = ROOT / "android/demo"
    aar = demo / f"libs/storepack-android-{RELEASE}.aar"
    require((demo / "libs/storepack.version").read_text().strip() == cfg["sdk_version"] == RELEASE,
            "Wrong Android SDK release")
    require(hashlib.sha256(aar.read_bytes()).hexdigest() == cfg["storepack_aar_sha256"],
            "Wrong StorePack AAR")
    java = demo / "src/main/java/io/github/zzjzzj1/storepack/demo/Benchmark.java"
    require(hashlib.sha256(java.read_bytes()).hexdigest() == cfg["benchmark_sha256"],
            "Demo timing code changed")
    require(all(re.fullmatch(r"[0-9a-f]{64}", h) for h in cfg["device_files_sha256"].values()),
            "Invalid executable digest")
    require(hashlib.sha256((HERE / "round.sh").read_bytes()).hexdigest() ==
            cfg["device_files_sha256"]["round.sh"], "Measurement script changed")
    with zipfile.ZipFile(aar) as z:
        lib = "libstorepack_jni.so"
        require(hashlib.sha256(z.read(f"jni/{cfg['abi']}/{lib}")).hexdigest()
                == cfg["device_files_sha256"][lib], "Wrong StorePack native library")

    apps = records("cases.csv", cfg["case_manifest_sha256"])
    require([int(a["id"]) for a in apps] == list(range(1, 101))
            and len({a["package"] for a in apps}) == len({a["apk_sha256"] for a in apps}) == 100,
            "Expected 100 different APKs")
    for app in apps:
        require(app["format"] == "ZZJZZH01" and all(re.fullmatch(r"[0-9a-f]{64}", app[k])
                for k in ("apk_sha256", "zstd_sha256", "apkr_sha256")), app["package"])
        for field in ("apk_bytes", "apkr_bytes", "zstd_bytes", "payload_bytes", "deflate_bytes"):
            app[field] = int(app[field])
        require(0 <= app["deflate_bytes"] <= app["payload_bytes"] <= app["apk_bytes"]
                and min(app["apk_bytes"], app["apkr_bytes"], app["zstd_bytes"]) > 0, app["name"])
        app["saving"] = 1 - app["apkr_bytes"] / app["zstd_bytes"]

    groups = defaultdict(list)
    end = defaultdict(int)
    for row in records("trials.csv", cfg["trials_sha256"]):
        device = row["device"]
        require(device in cfg["devices"] and int(row["boot_start_ns"]) >= end[device],
                f"Invalid or overlapping measurement: {device} / {row['id']}")
        end[device] = int(row["boot_end_ns"])
        groups[device, row["id"]].append(row)
    require(len(groups) == len(apps) * len(cfg["devices"]), "Unexpected devices or APKs")
    for device in cfg["devices"]:
        for app in apps:
            app[device] = measure(groups[device, app["id"]], app, cfg)
    return cfg, apps


def per100(apps, device, cache, method):
    total = math.fsum(a[device][cache, method][0] for a in apps)
    return total * 100 * MIB / sum(a["apk_bytes"] for a in apps)


def totals(apps):
    return [sum(app[k] for app in apps) for k in ("apk_bytes", "zstd_bytes", "apkr_bytes")]


def intro(cfg, apps):
    original, direct, wire = totals(apps)
    return (
        "StorePack APK 是面向 Android 应用商店全量分发的无损压缩库。服务端利用 APK 中已有的 DEFLATE 结构缩小下载包。"
        "客户端支持**边下载边还原、多线程解码和顺序流式写入**，可直接写入文件或 Android 安装会话。还原的 APK 与原签名文件逐字节一致。\n\n"
        f"在抖音、微信、支付宝、淘宝等 **{len(apps)} 款主流 Android 应用**上，"
        f"StorePack 的下载总量比原 APK 少 **{1 - wire / original:.2%}**，比直接 Zstd 19 少 **{1 - wire / direct:.2%}**。"
        "按每 100 MiB 原包折算，[真机冷读](#真机基准)时，"
        + "，".join(
            f"{d['name']} 的文件和流式还原分别比 Zstd JNI 多用 "
            f"**{per100(apps, k, 'cold', 'file') - per100(apps, k, 'cold', 'zstd'):.0f} ms** "
            f"和 **{per100(apps, k, 'cold', 'stream') - per100(apps, k, 'cold', 'zstd'):.0f} ms**"
            for k, d in cfg["devices"].items()) + "。"
    )


def benefits(cfg, apps):
    orig, direct, wire = totals(apps)
    z, s = 100 * direct / orig, 100 * wire / orig
    shipments, installs = 165_200_000, 30
    annual = (z - s) * shipments * installs
    traffic = annual / 1024 * 0.11
    peak = annual * MIB * 8 / (365 * 86400 * 1e6) * 2 * 0.48 * 365
    lines = [
        f"**已使用 Zstd 的商店**每分发 100 MiB 原包，下载量从 {z:.2f} MiB 降至 {s:.2f} MiB，少传 **{z-s:.2f} MiB**。", "",
        "[小米 2025 年报](https://ir.mi.com/system/files-encrypted/nasdaq_kms/assets/2026/04/28/5-29-08/Xiaomi%202025%20AR_EN.pdf#page=14)"
        f"披露全球智能手机出货量为 {shipments / 1e8:.3f} 亿台。以此为规模参考，假设每台新机安装 {installs} 款应用，"
        f"平均原包为 100 MiB，全年共 {shipments * installs / 1e8:.2f} 亿次全量下载。"
        f"按样本的总节省率估算，每台新机少传 {(z-s)*installs:.1f} MiB，全年少传 **{annual / 2**30:.2f} PiB**。"
        "只计新增设备，未计存量设备的新装、重装和升级。", "",
        "| CDN 计费方式 | 假设 | 年节省估算 |", "| --- | --- | ---: |",
        f"| 按流量 | 0.11 元/GiB | **{traffic/1e4:,.0f} 万元** |",
        f"| 按峰值带宽 | 0.48 元/(Mbps·天)，峰值降幅为平均降幅的 2 倍 | **{peak/1e4:,.0f} 万元** |", "",
        "两种计费方式独立估算，不能相加。实际收益取决于应用构成、商店覆盖率和计费合同。", "",
        "### 下载与还原用时", "",
        "以 100 MiB 原包为例，按固定网速先下载再还原。下载时间按各方案的包体计算，还原时间采用真机冷读实测值。"
        "下表单位为秒，净省时间和比例均相对直接 Zstd 19。", "",
        "| 设备 | 网速 | Zstd JNI | 文件还原 | 文件净省 | 流式还原 | 流式净省 |",
        "| --- | ---: | ---: | ---: | ---: | ---: | ---: |",
    ]
    wins = {}
    for device, info in cfg["devices"].items():
        for speed in (5, 10):
            base = z / speed + per100(apps, device, "cold", "zstd") / 1000
            row = [info["name"], f"{speed} MiB/s", f"{base:.3f}"]
            for method in ("file", "stream"):
                duration = s / speed + per100(apps, device, "cold", method) / 1000
                delta = base - duration
                row.extend([f"{duration:.3f}", f"{delta:.3f}（**{delta/base:.2%}**）"])
                wins[device, speed, method] = sum(
                    (a["zstd_bytes"] - a["apkr_bytes"]) / MIB / speed >
                    (a[device]["cold", method][0] - a[device]["cold", "zstd"][0]) / 1000
                    for a in apps)
            lines.append("| " + " | ".join(row) + " |")
    if min(wins.values()) == len(apps):
        lines += ["", f"按单款应用的实际大小和冷读耗时计算，在两种网速、两台设备上，文件和流式接口都能缩短全部 {len(apps)} 款应用的下载与还原总用时。"]
    lines += ["", "以上估算不含网络波动、系统安装和首次启动。边下载边还原时，网络传输与解码可以重叠。"]
    return "\n".join(lines)


def benchmark(cfg, apps):
    original, direct, wire = totals(apps)
    runs = len(cfg["devices"]) * len(apps) * len(CACHES) * len(METHODS) * cfg["rounds"]
    lines = [
        f"我们用 **StorePack Android {cfg['sdk_version']} 正式 AAR** 和 **Zstd JNI {cfg['zstd_jni']}**，"
        f"在一台高端机和一台低端机上交错测试了同一批 {len(apps)} 款应用。"
        f"共 **{runs:,} 次还原**，所有输出都在手机上与原签名 APK 逐字节比对，全部一致。", "",
        "| 设备档位 | 机型 | 处理器 | 系统 | 逐应用结果 |",
        "| --- | --- | --- | --- | --- |",
    ]
    for key, info in cfg["devices"].items():
        soc = {"SDM845": "骁龙 845"}.get(info["soc"], info["soc"])
        lines.append(f"| {info['tier']} | {info['name']} | {soc} | Android {info['android']} "
                     f"| [{len(apps)} 款明细](benchmarks/android/{key}.md) |")
    lines += [
        "", "档位按本次还原任务的实测处理能力划分，仅代表这两台设备。", "",
        "### 下载量", "",
        f"每款应用下载一次。{sum(a['saving'] > 0 for a in apps)} 款 APKR 均小于直接 Zstd，"
        f"单款节省率中位数为 **{median(a['saving'] for a in apps):.2%}**。", "",
        "| 原 APK | 直接 Zstd 19 | StorePack | 相对 Zstd 少传 |",
        "| ---: | ---: | ---: | ---: |",
        f"| {original/2**30:.3f} GiB | {direct/2**30:.3f} GiB | {wire/2**30:.3f} GiB "
        f"| **{(direct-wire)/MIB:,.2f} MiB（{1-wire/direct:.2%}）** |", "",
        "### 每 100 MiB 原包的还原耗时", "",
        "单位为 ms。每款应用、每种接口、每种缓存状态各测 6 次，取中位数后相加，再按原 APK 总大小折算。"
        "额外耗时相对 Zstd JNI，差值在四舍五入前计算。", "",
        "| 设备 | 缓存 | Zstd JNI | 文件还原 | 文件额外 | 流式还原 | 流式额外 |",
        "| --- | --- | ---: | ---: | ---: | ---: | ---: |",
    ]
    rss = []
    for key, info in cfg["devices"].items():
        for cache, label in CACHES.items():
            z, f, s = (per100(apps, key, cache, m) for m in METHODS)
            prefix = f"| {info['name']} | {label} |"
            lines.append(f"{prefix} {z:.2f} | {f:.2f} | {f-z:+.2f} | {s:.2f} | {s-z:+.2f} |")
            peaks = []
            for method in METHODS:
                typical = median(a[key][cache, method][1] for a in apps) / 1024
                maximum = max(a[key][cache, method][2] for a in apps) / 1024
                peaks.append(f"{typical:.2f} / {maximum:.2f}")
            rss.append(prefix + " " + " | ".join(peaks) + " |")
    lines += [
        "", "文件接口 `restoreFile` 并行写入新 APK 的目标偏移。流式接口 `restore` 按顺序写入输出流。"
        "两者都使用 4 个工作线程和 40 MiB 在途分包预算。Zstd JNI 单线程解码单帧文件。"
        "计时包含打开、还原、写入和关闭文件，不含下载、缓存准备、强制刷盘、校验和安装。", "",
        "### 进程峰值 RSS", "",
        "每格为**典型值 / 最高值**，单位为 MiB。典型值是各应用 6 次峰值中位数的中位数。"
        "最高值是该设备、缓存状态和接口下全部 600 次测量的最大值。", "",
        "| 设备 | 缓存 | Zstd JNI | 文件还原 | 流式还原 |",
        "| --- | --- | ---: | ---: | ---: |", *rss, "",
        "RSS 覆盖整个 Android 进程，包括 ART、Java 堆、原生库、线程栈和解码缓冲区。"
        "40 MiB 只限制 StorePack 同时处理的分包缓冲，进程总内存还包括上述其他开销。",
    ]
    return "\n".join(lines)


def sizes(apps):
    lines = [
        "# StorePack 与直接 Zstd 19 · 下载量", "",
        "[双机汇总](../../README.md#真机基准) · [测量方法](README.md) · [原始字节数](cases.csv)", "",
        "单位为 MiB。原 APK 列给出样本规模。节省率为少传的字节占直接 Zstd 字节数的比例。"
        "DEFLATE 占比按 ZIP 条目压缩后的负载字节计算。", "",
        "| 应用 | 原 APK | DEFLATE 占比 | 直接 Zstd 19 | StorePack | 少传 | 节省率 |",
        "| --- | ---: | ---: | ---: | ---: | ---: | ---: |",
    ]
    for a in apps:
        z, s = a["zstd_bytes"], a["apkr_bytes"]
        lines.append(f"| {a['name']} | {a['apk_bytes']/MIB:.2f} | {a['deflate_bytes']/a['payload_bytes']:.2%} "
                     f"| {z/MIB:.2f} | {s/MIB:.2f} | {(z-s)/MIB:.2f} | {a['saving']:.2%} |")
    orig, z, s = totals(apps)
    ratio = sum(a["deflate_bytes"] for a in apps) / sum(a["payload_bytes"] for a in apps)
    lines.append(f"| **合计** | {orig/MIB:,.2f} | {ratio:.2%} | {z/MIB:,.2f} | {s/MIB:,.2f} | "
                 f"**{(z-s)/MIB:,.2f}** | **{1-s/z:.2%}** |")
    return "\n".join(lines) + "\n"


def phone_table(device, info, apps):
    lines = [
        f"# {info['name']} · 还原耗时与进程峰值", "",
        "[双机汇总](../../README.md#真机基准) · [下载量](sizes.md) · [还原耗时](#还原耗时) · "
        "[峰值 RSS](#峰值-rss) · [结果 CSV](results.csv) · [测量方法](README.md)", "",
        f"{info['tier']}样本，{info['soc']}，Android {info['android']}。"
        "每项均取同一应用在相同缓存状态、相同接口下 6 次真机测量的中位数。"
        "文件列对应 StorePack 的 `restoreFile`，流式列对应 `restore`，Zstd 列使用 Zstd JNI。",
    ]
    for title, index, detail in (
        ("还原耗时", 0, "单位为 ms。表中为整款应用的还原耗时，包含打开和关闭文件。"),
        ("峰值 RSS", 1, "单位为 MiB。表中为整个 Android 进程的 RSS 峰值。"),
    ):
        lines += [
            "", "## " + title, "", detail, "",
            "| 应用 | 冷读 Zstd | 冷读文件 | 冷读流式 | 热读 Zstd | 热读文件 | 热读流式 |",
            "| --- | ---: | ---: | ---: | ---: | ---: | ---: |",
        ]
        for app in apps:
            values = [app[device][c, m][index] for c in CACHES for m in METHODS]
            cells = " | ".join(f"{v / (1024 if index else 1):.2f}" for v in values)
            lines.append(f"| {app['name']} | {cells} |")
    return "\n".join(lines) + "\n"


def csv_table(cfg, apps):
    out = io.StringIO()
    writer = csv.writer(out, lineterminator="\n")
    writer.writerow(["device", "id", "name", "package", "version", "cache", "apk_bytes",
                     "zstd_bytes", "apkr_bytes", "saved_bytes", "saving_pct",
                     "zstd_ms", "file_ms", "stream_ms", "file_extra_ms", "stream_extra_ms",
                     *(f"{m}_{metric}_peak_rss_kib" for metric in ("median", "max") for m in METHODS)])
    for key in cfg["devices"]:
        for a in apps:
            for cache in CACHES:
                runs = [a[key][cache, m] for m in METHODS]
                z, f, s = (r[0] for r in runs)
                writer.writerow([
                    key, a["id"], a["name"], a["package"], a["version"], cache,
                    a["apk_bytes"], a["zstd_bytes"], a["apkr_bytes"],
                    a["zstd_bytes"] - a["apkr_bytes"], f"{100*a['saving']:.6f}",
                    *(f"{ms:.7f}" for ms in (z, f, s, f-z, s-z)),
                    *(r[idx] for idx in (1, 2) for r in runs),
                ])
    return out.getvalue()


def release_notes(apps):
    tag = f"v{RELEASE}"
    tree = f"{REPO}/tree/{tag}"
    readme = f"{REPO}/blob/{tag}/README.md"
    assets = f"{REPO}/releases/download/{tag}"
    aar = f"{assets}/storepack-android-{RELEASE}.aar"
    original, direct, wire = totals(apps)
    lines = [
        f"StorePack APK {RELEASE} 面向 Android 应用商店的全量分发。"
        "服务端缩小下载包，客户端多线程还原，可直接写入安装会话。还原结果与原签名 APK 逐字节一致。", "",
        f"在 [**{len(apps)} 款主流应用**]({tree}/benchmarks/android/sizes.md) 上，"
        f"总下载量比原 APK 少 **{1 - wire / original:.2%}**，比直接 Zstd 19 少 **{1 - wire / direct:.2%}**。", "",
        "## Android SDK", "",
        f"[下载 AAR]({aar}) · [SHA-256]({aar}.sha256) · "
        f"[接入文档]({tree}/android) · [Demo 源码]({tree}/android/demo)", "",
        "同一个 AAR 支持 Android 7.0 及以上的 `armeabi-v7a` 和 `arm64-v8a`。", "",
        "- `restoreFile` 将本地 APKR 并行还原到新文件，可供厂商安装器直接使用。",
        "- `restore` 从输入流读取 APKR，按序写入输出流，支持边下载边还原。", "",
        "默认使用 4 个工作线程和 40 MiB 共享分包缓冲预算。最低预算为 25 MiB，进程内存还包括 Zstd 上下文和线程栈等开销。", "",
        "## 命令行工具", "",
        "选择对应平台的压缩包，解压后运行 `./storepack-apk --help`。CLI 生成的 APKR 可直接交给 Android SDK 还原。", "",
        " · ".join(f"[{name}]({assets}/storepack-apk-{tag}-{platform}.tar.gz)" for name, platform in [
            ("Linux x86-64", "linux-x86_64"), ("Linux ARM64", "linux-arm64"),
            ("macOS 通用版", "macos-universal"), ("Android arm64-v8a", "android-arm64-v8a")]), "",
        f"[全部附件校验值]({assets}/SHA256SUMS) · [命令行用法]({readme}#快速开始) · "
        f"[算法与文件格式]({readme}#算法与文件格式) · [双机基准]({REPO}/blob/main/README.md#真机基准)",
    ]
    return "\n".join(lines) + "\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--check", action="store_true", help="verify the committed reports")
    mode.add_argument("--write", action="store_true", help="render reports from validated measurements")
    args = parser.parse_args()
    cfg, apps = load()
    path = ROOT / "README.md"
    text = path.read_text(encoding="utf-8")
    for key, render in (("summary", intro), ("benefits", benefits), ("benchmark", benchmark)):
        start, end = (f"<!-- android-{key}-{p} -->" for p in ("start", "end"))
        require(text.count(start) == text.count(end) == 1 and text.index(start) < text.index(end), key)
        text = text.split(start)[0] + start + "\n\n" + render(cfg, apps) + "\n\n" + end + text.split(end)[1]
    files = {path: text, HERE / "results.csv": csv_table(cfg, apps), HERE / "sizes.md": sizes(apps),
             ROOT / "docs/release.md": release_notes(apps)}
    for key, info in cfg["devices"].items():
        files[HERE / f"{key}.md"] = phone_table(key, info, apps)
    for file, content in files.items():
        if args.write:
            file.write_text(content, encoding="utf-8")
        else:
            require(file.read_text(encoding="utf-8") == content, f"Stale benchmark: {file}")
    count = len(apps) * len(cfg["devices"]) * len(METHODS) * len(CACHES)
    print(f"Validated {len(apps)} APKs on {len(cfg['devices'])} devices, "
          f"{count * cfg['rounds']:,} byte-verified measurements.")


if __name__ == "__main__":
    main()
