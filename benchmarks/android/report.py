"""Validate paired Android measurements and render the current public benchmark."""
import argparse
import csv
import hashlib
import io
import json
import math
import re
from collections import Counter, defaultdict
from pathlib import Path
from statistics import median

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
MIB = 1 << 20
REPO = "https://github.com/zzjzzj1/storepack-apk"
CACHES = {"cold": "冷读", "warm": "热读"}
METHODS = {"zstd": "zstd_bytes", "storepack": "apkr_bytes"}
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
    method = r["codec"]
    n = app[METHODS[method]]
    pages = (n + config["page_size"] - 1) // config["page_size"]
    threads = 1 if method == "zstd" else config["workers"]
    context = f"{r['device']}/{app['package']}/{r['round']}/{r['cache']}/{method}"
    require(int(r["input_bytes"]) == n and int(r["output_bytes"]) == app["apk_bytes"]
            and r["byte_compared"] == "True" and int(r["threads"]) == threads, context)
    require(int(r["total_pages"]) == pages and
            int(r["resident_pages"]) == (0 if r["cache"] == "cold" else pages), context)
    require(int(r["thermal_status"]) == 0 and float(r["battery_c"]) < 43, context)
    elapsed = int(r["boot_end_ns"]) - int(r["boot_start_ns"])
    require(0 < float(r["first_write_ms"]) <= float(r["restore_ms"]) <= float(r["synced_ms"])
            and int(r["rss_kib"]) > 0 and 0 < int(r["process_cpu_ns"]) <= 8 * elapsed, context)
    require(abs(elapsed - 1e6 * float(r["restore_ms"])) <= 30000 + 2 * int(r["max_boundary_read_ns"]),
            f"Clock mismatch: {context}")


def measure(rows, app, config):
    """Preserve the observed pair order. Exclude only the designated warm-up round."""
    name = app["package"]
    require(len(rows) == 28, name)
    require(all(int(x["boot_end_ns"]) <= int(y["boot_start_ns"]) for x, y in zip(rows, rows[1:])), name)
    samples = defaultdict(list)
    first = Counter()
    previous = None
    for i in range(7):
        block = rows[i * 4:i * 4 + 4]
        require({r["round"] for r in block} == {str(i)} and block[0]["cache"] != previous, name)
        require({block[0]["cache"], block[2]["cache"]} == set(CACHES), name)
        previous = block[0]["cache"]
        for pair in (block[:2], block[2:]):
            cache = pair[0]["cache"]
            require(pair[1]["cache"] == cache and {r["codec"] for r in pair} == set(METHODS), name)
            if i:
                first[cache, pair[0]["codec"]] += 1
            for r in pair:
                validate_run(r, app, config)
                if i:
                    samples[cache, r["codec"]].append(r)
    stats = {}
    for cache in CACHES:
        for method in METHODS:
            keep = samples[cache, method]
            require(len(keep) == 6 and first[cache, method] == 3, name)
            # Median of six microsecond values has half-microsecond resolution.
            times = [round(float(r["restore_ms"]) * 1000) for r in keep]
            peaks = [int(r["rss_kib"]) for r in keep]
            stats[cache, method] = (median(times) / 1000, median(peaks), max(peaks))
    return stats


def load():
    cfg = CONFIG
    for key in ("client_sha256", "bench_sha256", "timing_manifest_sha256"):
        require(re.fullmatch(r"[0-9a-f]{64}", cfg[key]), f"Missing timing provenance: {key}")
    require(set(cfg["devices"]) == {"redmi", "oneplus"}, "Wrong benchmark devices")
    sdk = ROOT / "android/demo/libs/storepack.version"
    require(sdk.read_text().strip() == RELEASE and
            (sdk.parent / f"storepack-android-{RELEASE}.aar").is_file(), "Wrong Android SDK release")
    require((cfg["zstd"], cfg["level"], cfg["workers"], cfg["budget_mib"], cfg["rounds"],
             cfg["warmup"], cfg["page_size"], cfg["api"]) ==
            ("1.5.7", 19, 4, 40, 6, 1, 4096, "apk_replay_restore_stream"), "Unexpected parameters")
    apps = records("cases.csv", cfg["case_manifest_sha256"])
    require([int(a["id"]) for a in apps] == list(range(1, 101))
            and len({a["package"] for a in apps}) == len({a["apk_sha256"] for a in apps}) == 100,
            "Expected 100 different APKs")
    for app in apps:
        require(app["format"] == "ZZJZZH01" and re.fullmatch(r"[0-9a-f]{64}", app["apkr_sha256"]),
                f"Invalid APKR verification case: {app['package']}")
        for field in ("apk_bytes", "apkr_bytes", "zstd_bytes", "payload_bytes", "deflate_bytes"):
            app[field] = int(app[field])
        require(0 <= app["deflate_bytes"] <= app["payload_bytes"] <= app["apk_bytes"]
                and min(app["apk_bytes"], app["apkr_bytes"], app["zstd_bytes"]) > 0, app["name"])
        app["saving"] = 1 - app["apkr_bytes"] / app["zstd_bytes"]
    groups = defaultdict(list)
    for row in records("trials.csv", cfg["trials_sha256"]):
        groups[row["device"], row["id"]].append(row)
    require(len(groups) == 200, "Unexpected devices or APKs")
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
    _, direct, wire = totals(apps)
    return (
        "StorePack APK 是面向 Android 应用商店全量分发的无损压缩库。服务端利用 APK 中已有的 DEFLATE 结构缩小下载包。"
        "客户端支持**边下载边还原、多线程解码和顺序流式写入**，可直接写入文件或 Android 安装会话。还原的 APK 与原签名文件逐字节一致。\n\n"
        f"在抖音、微信、支付宝、淘宝等 **{len(apps)} 款主流 Android 应用**上，StorePack 的下载总量比直接 Zstd 19 "
        f"少 **{1 - wire / direct:.2%}**。按[双机流式基准](#真机基准)折算，每冷读还原 100 MiB 原包，"
        + "，".join(
            f"{d['name']}（{d['tier']}样本）多用 **{per100(apps, k, 'cold', 'storepack') - per100(apps, k, 'cold', 'zstd'):.0f} ms**"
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
        "以 100 MiB 原包为例，按固定网速先下载再还原，取各设备冷读实测值。"
        "估算不含系统安装和首次启动。边下载边还原时，网络传输与解码可以重叠。", "",
        "| 设备 | 网速 | 直接 Zstd 19 | StorePack | 净省时间 | 缩短比例 |",
        "| --- | ---: | ---: | ---: | ---: | ---: |",
    ]
    for device, d in cfg["devices"].items():
        for speed in (5, 10):
            a = z / speed + per100(apps, device, "cold", "zstd") / 1000
            b = s / speed + per100(apps, device, "cold", "storepack") / 1000
            lines.append(f"| {d['name']} | {speed} MiB/s | {a:.2f} 秒 | {b:.2f} 秒 | "
                         f"**{a-b:.2f} 秒** | **{1-b/a:.2%}** |")
    return "\n".join(lines)


def benchmark(cfg, apps):
    _, direct, wire = totals(apps)
    n = len(apps)
    measured = n * len(cfg["devices"]) * len(METHODS) * len(CACHES) * cfg["rounds"]
    checks = measured + measured // cfg["rounds"] * cfg["warmup"]
    lines = [
        f"我们在**一台高端机和一台低端机**上完成了同一批 {n} 款应用的交错测试。"
        f"每款下载一次，直接 Zstd 共 {direct / 2**30:.3f} GiB，StorePack 共 {wire / 2**30:.3f} GiB，"
        f"少传 **{(direct-wire)/MIB:,.2f} MiB**。StorePack 在 {sum(a['saving'] > 0 for a in apps)} 款应用上缩小了下载包，"
        f"单款节省率中位数为 **{median(a['saving'] for a in apps):.2%}**。", "",
        "| 设备档位 | 机型 | 处理器 | 系统 | 逐应用结果 |", "| --- | --- | --- | --- | --- |",
    ]
    for key, d in cfg["devices"].items():
        chip = "骁龙 845" if d["soc"] == "SDM845" else d["soc"]
        lines.append(f"| {d['tier']} | {d['name']} | {chip} | Android {d['android']} | "
                     f"[{n} 款明细](benchmarks/android/{key}.md) |")
    lines += [
        "", "档位按本次设备的实测处理能力划分。一加 6T 作为低端性能样本，结果仅代表这两台设备。", "",
        "### 流式还原耗时", "",
        f"耗时和内存来自 {cfg['date']} 的原生流式接口基准，供接入评估参考。"
        "本次发布未重新计时全部应用。测试程序和解码库的摘要见 [run.json](benchmarks/android/run.json)。", "",
        "单位为 ms，按每 100 MiB 原 APK 折算。先取每款应用 6 次正式测量的中位数，再将耗时相加并按原包总量换算。", "",
        "| 设备 | 缓存 | 直接 Zstd 19 | StorePack | 额外耗时 |",
        "| --- | --- | ---: | ---: | ---: |",
    ]
    for key, d in cfg["devices"].items():
        for cache, label in CACHES.items():
            a, b = (per100(apps, key, cache, m) for m in METHODS)
            lines.append(f"| {d['name']} | {label} | {a:.2f} | {b:.2f} | {b-a:+.2f} |")
    lines += [
        "", "### 进程峰值 RSS", "",
        "单位为 MiB。典型值先取每款应用 6 次进程峰值的中位数，再取所有应用的中位数。最高值取全部正式测量中的最大值。", "",
        "| 设备 | 缓存 | Zstd 典型值 | StorePack 典型值 | Zstd 最高值 | StorePack 最高值 |",
        "| --- | --- | ---: | ---: | ---: | ---: |",
    ]
    for key, d in cfg["devices"].items():
        for cache, label in CACHES.items():
            typical = [median(a[key][cache, m][1] for a in apps) / 1024 for m in METHODS]
            highest = [max(a[key][cache, m][2] for a in apps) / 1024 for m in METHODS]
            cells = " | ".join(f"{v:.2f}" for v in typical + highest)
            lines.append(f"| {d['name']} | {label} | {cells} |")
    lines += [
        "", "直接 Zstd 使用单帧单线程解码。StorePack 使用 4 个工作线程和 40 MiB 在途缓冲预算。"
        "两种方案在手机本地交错运行，从打开文件计时到按顺序写完最后一个 APK 字节。"
        "不含网络、缓存准备、强制刷盘、校验及安装。差值均用未取整数据计算。"
        f"两台设备共计 **{measured:,} 次正式计时**，加上预热共 **{checks:,} 次还原**，输出均与原签名 APK 逐字节一致。",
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
        f"# {info['name']} · StorePack 与直接 Zstd 19", "",
        "[双机汇总](../../README.md#真机基准) · [下载量](sizes.md) · [还原耗时](#还原耗时) · "
        "[峰值 RSS](#峰值-rss) · [结果 CSV](results.csv) · [测量方法](README.md)", "",
        f"{info['tier']}样本，{info['soc']}，Android {info['android']}。"
        "每个数值均为同一款应用、同一方案和同一缓存条件下 6 次正式测量的中位数。"
    ]
    for title, index, unit in (("还原耗时", 0, "ms，整款应用还原至写完最后一个字节"), ("峰值 RSS", 1, "MiB，整个还原进程的内存峰值")):
        lines += ["", "## " + title, "", f"单位为 {unit}。", "",
                  "| 应用 | 冷读 Zstd | 冷读 StorePack | 热读 Zstd | 热读 StorePack |",
                  "| --- | ---: | ---: | ---: | ---: |"]
        for a in apps:
            numbers = [a[device][c, m][index] for c in CACHES for m in METHODS]
            values = " | ".join(f"{v / (1024 if index else 1):.2f}" for v in numbers)
            lines.append(f"| {a['name']} | {values} |")
    return "\n".join(lines) + "\n"


def csv_table(cfg, apps):
    out = io.StringIO()
    writer = csv.writer(out, lineterminator="\n")
    writer.writerow(["device", "id", "name", "package", "version", "cache", "apk_bytes", "zstd_bytes",
                     "apkr_bytes", "saved_bytes", "saving_pct", "zstd_ms", "storepack_ms", "extra_ms",
                     "zstd_median_peak_rss_kib", "storepack_median_peak_rss_kib",
                     "zstd_max_peak_rss_kib", "storepack_max_peak_rss_kib"])
    for key in cfg["devices"]:
        for a in apps:
            for cache in CACHES:
                z, s = (a[key][cache, m] for m in METHODS)
                writer.writerow([key, a["id"], a["name"], a["package"], a["version"], cache,
                                 a["apk_bytes"], a["zstd_bytes"], a["apkr_bytes"],
                                 a["zstd_bytes"] - a["apkr_bytes"], f"{100*a['saving']:.6f}",
                                 f"{z[0]:.4f}", f"{s[0]:.4f}", f"{s[0]-z[0]:.4f}",
                                 z[1], s[1], z[2], s[2]])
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
        "选择对应平台的压缩包，解压后运行 `./storepack-apk --help`。CLI 和 SDK 使用 `ZZJZZH01` 分发格式。", "",
        " · ".join(f"[{name}]({assets}/storepack-apk-{tag}-{platform}.tar.gz)" for name, platform in [
            ("Linux x86-64", "linux-x86_64"), ("Linux ARM64", "linux-arm64"),
            ("macOS 通用版", "macos-universal"), ("Android arm64-v8a", "android-arm64-v8a")]), "",
        f"[全部附件校验值]({assets}/SHA256SUMS) · [命令行用法]({readme}#快速开始) · "
        f"[算法与文件格式]({readme}#算法与文件格式) · [双机基准]({readme}#真机基准)",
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
          f"{count * cfg['rounds']:,} measured runs and {count * cfg['warmup']:,} warm-ups.")


if __name__ == "__main__":
    main()
