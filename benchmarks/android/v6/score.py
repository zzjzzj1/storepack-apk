"""Audit the fixed 100-app experiment and render public tables from accepted trials."""
import csv
import gzip
import io
import json
from pathlib import Path
import re
from statistics import median


HERE = Path(__file__).resolve().parent
MIB = 1 << 20
CACHES = ("cold", "warm")
METHODS = ("zstd", "v6")
METRICS = ("restore_ms", "synced_ms", "first_write_ms", "rss_kib",
           "peak_cpu_pct_20ms", "mean_cpu_pct", "process_cpu_ns")


def require(ok, message):
    if not ok:
        raise ValueError(message)


def audit(app, page_size):
    package = app["package"]
    require(re.fullmatch(r"[A-Za-z0-9_.]+", package) and
            all(re.fullmatch(r"[a-f0-9]{64}", app[k + "_sha256"])
                for k in ("apk", "zstd", "apkr")), package)
    require(app["format"] in ("APKRPL04", "APKRPL05")
            and 0 < app["transformed_bytes"] <= app["deflate_bytes"]
            <= app["payload_bytes"] <= app["apk_bytes"]
            and 0 < app["deflate_files"] <= app["files"], package)
    require([s["when"] for s in app["thermal"]] == [str(i) for i in range(7)] + ["end"]
            and all(s["thermal_status"] == 0 and s["battery_c"] < 43 for s in app["thermal"]), package)
    rows = app["trials"]
    require(len(rows) == 28 and all(a["boot_end_ns"] <= b["boot_start_ns"]
                                   for a, b in zip(rows, rows[1:])), package)
    expected = []
    odd = int(app["id"]) % 2 == 1
    for i in range(7):
        caches = CACHES if (i % 2 == 1) == odd else CACHES[::-1]
        codecs = METHODS if (i in (0, 1, 4, 5)) != odd else METHODS[::-1]
        expected.extend((i, cache, pos, method)
                        for cache in caches for pos, method in enumerate(codecs, 1))
    require([(r["round"], r["cache"], r["position"], r["codec"]) for r in rows] == expected,
            f"Different interleaving for {package}")
    for row in rows:
        size = app["apkr_bytes" if row["codec"] == "v6" else "zstd_bytes"]
        pages = (size + page_size - 1) // page_size
        elapsed = row["boot_end_ns"] - row["boot_start_ns"]
        require(row["input_bytes"] == size and row["output_bytes"] == app["apk_bytes"]
                and row["byte_compared"] is True and row["total_pages"] == pages
                and row["resident_pages"] == (pages if row["cache"] == "warm" else 0)
                and 0 < row["first_write_ms"] <= row["restore_ms"] <= row["synced_ms"]
                and abs(elapsed - row["restore_ms"]*1e6) <= 30000 + 2*row["max_boundary_read_ns"]
                and row["rss_kib"] > 0 and row["process_cpu_ns"] > 0, package)
        if row["round"]:
            require(0 < row["mean_cpu_pct"] <= 800 and 0 < row["peak_cpu_pct_20ms"] <= 800
                    and row["threads_observed"] == (1 if row["codec"] == "zstd" else 5), package)
    for cache in CACHES:
        for method in METHODS:
            keep = [r for r in rows if r["round"] and r["cache"] == cache and r["codec"] == method]
            require(len(keep) == 6 and sum(r["position"] == 1 for r in keep) == 3, package)
            for metric in METRICS:
                app[f"{cache}_{method}_{metric}"] = median(r[metric] for r in keep)
        # Within each app, compare the two six-run medians before aggregating across apps.
        app[f"{cache}_delta"] = app[f"{cache}_v6_restore_ms"] - app[f"{cache}_zstd_restore_ms"]
    app["saving"] = 1 - app["apkr_bytes"] / app["zstd_bytes"]


def load():
    config = json.loads((HERE / "run.json").read_text())
    require((config["storepack"], config["level"], config["workers"], config["budget_mib"],
             config["warmup"], config["rounds"], config["cpu_window_ns"]) ==
            ("0.6.0", 19, 4, 40, 1, 6, 20000000), "Unexpected benchmark configuration")
    with (HERE / "cases.csv").open(encoding="utf-8", newline="") as f:
        apps = list(csv.DictReader(f))
    with gzip.open(HERE / "trials.json.gz", "rt", encoding="utf-8") as f:
        groups = json.load(f)["apps"]
    require(len(apps) == len(groups) == len({a["package"] for a in apps})
            == len({a["apk_sha256"] for a in apps}) == 100, "Expected 100 distinct APKs")
    require([a["package"] for a in apps] == [g["package"] for g in groups]
            and [int(a["id"]) for a in apps] == list(range(1, 101)), "Unexpected case order")
    for app, group in zip(apps, groups):
        for k in ("apk_bytes", "zstd_bytes", "apkr_bytes", "transformed_bytes",
                  "files", "deflate_files", "payload_bytes", "deflate_bytes"):
            app[k] = int(app[k])
        app.update(group)
        audit(app, config["page_size"])
    require(sum(len(a["trials"]) for a in apps) == config["accepted"] == 2800
            and sum(bool(r["round"]) for a in apps for r in a["trials"])
            == config["formal"] == 2400, "Unexpected run count")
    return apps


def total(apps, key):
    return sum(a[key] for a in apps)


def scale(apps, key):
    return total(apps, key) * 100 * MIB / total(apps, "apk_bytes")


def mean_size(apps, key):
    """Published size per 100 MiB of original APK, weighted by original bytes."""
    return scale(apps, key) / MIB


def typical(apps, key):
    return median(a[key] for a in apps)


def intro(apps):
    orig, direct, wire = (total(apps, k) for k in ("apk_bytes", "zstd_bytes", "apkr_bytes"))
    return (
        "StorePack APK 是面向 Android 应用商店全量分发的无损压缩库。服务端利用 APK 内已有的 DEFLATE 结构缩小下载包。"
        "客户端支持**边下载边还原、多线程解码和顺序流式写入**，可直接写入文件或 Android 安装会话。"
        "还原后的 APK 与原签名文件逐字节一致。\n\n"
        f"在抖音、微信、支付宝、淘宝等 **{len(apps)} 款主流 Android 应用**上，StorePack 0.6.0 的总下载量"
        f"比原始 APK 小 **{1-wire/orig:.2%}**，比直接 Zstd 19 再小 **{1-wire/direct:.2%}**。"
        f"按每 100 MiB 原包折算，真机冷读还原比直接 Zstd 多用 **{scale(apps, 'cold_delta'):.0f} ms**。"
    )


def benchmark(apps, reference):
    z, v = total(apps, "zstd_bytes"), total(apps, "apkr_bytes")
    lines = [
        f"每款下载一次，StorePack 合计比直接 Zstd 少传 **{(z-v)/MIB:,.2f} MiB**。"
        f"{sum(a['saving'] > 0 for a in apps)} 款应用的下载包均更小，单款节省率中位数为 **{typical(apps, 'saving'):.2%}**。",
        "",
        "**按每 100 MiB 原包折算**",
        "",
        "| 方案 | 下载量 | 冷读还原 | 热读还原 |",
        "| --- | ---: | ---: | ---: |",
        "| 原始 APK | 100.00 MiB | 无需还原 | 无需还原 |",
    ]
    for codec, size, name in [("zstd", "zstd_bytes", "直接 Zstd 19"),
                               ("v6", "apkr_bytes", "StorePack 0.6.0 + Zstd 19")]:
        lines.append(f"| {name} | {mean_size(apps, size):.2f} MiB | "
                     f"{scale(apps, 'cold_'+codec+'_restore_ms'):.2f} ms | "
                     f"{scale(apps, 'warm_'+codec+'_restore_ms'):.2f} ms |")
    lines += ["", "**逐应用统计，取 100 款的中位数**", "",
              "| 缓存 | Zstd 还原 | StorePack 还原 | 逐应用差值 | Zstd 峰值 RSS | StorePack 峰值 RSS |",
              "| --- | ---: | ---: | ---: | ---: | ---: |"]
    for cache, label in [("cold", "冷读"), ("warm", "热读")]:
        def value(key):
            return typical(apps, cache + "_" + key)
        lines.append(f"| {label} | {value('zstd_restore_ms'):.2f} ms | {value('v6_restore_ms'):.2f} ms | "
                     f"{value('delta'):+.2f} ms | {value('zstd_rss_kib')/1024:.2f} MiB | "
                     f"{value('v6_rss_kib')/1024:.2f} MiB |")
    lines += [
        "",
        "在 REDMI K80 Ultra（Android 17）上，直接 Zstd 用单帧单线程解码，StorePack 用 4 个工作线程和 40 MiB 共享缓冲。"
        "两种方案在冷、热缓存下交错测试，每款各测 6 次，取中位数。计时包含本地顺序读写，截止到写完 APK，"
        "不含网络、刷盘、比对和系统安装。2,800 次还原（含预热）均逐字节一致。",
        "",
        "每 100 MiB 耗时按总原包大小折算。逐应用差值先在同一应用内相减，再取中位数。",
        "",
        "[微软 preflate-rs](https://github.com/microsoft/preflate-rs) 对 DEFLATE 流进行完整解码，"
        "实测还原耗时明显较高，因此仅保留原 20 款的代表性测试，未扩展至 100 款。",
        "",
        "<details>", "<summary>三方对照 · 15 款共同通过逐字节校验的应用</summary>",
        "",
        "按每 100 MiB 原包折算。preflate-rs 0.8.0 取原有单次冷读数据，另两项取本轮六次冷读中位数。",
        "", *reference, "", "[preflate-rs 实测记录](benchmarks/android/preflate-once.json)", "", "</details>",
    ]
    return "\n".join(lines)


def csv_results(apps):
    buffer = io.StringIO()
    cols = ["id", "name", "package", "version", "apk_bytes", "zstd_bytes", "apkr_bytes", "saving"]
    for cache in CACHES:
        cols.extend(f"{cache}_{codec}_{k}" for codec in METHODS for k in METRICS)
        cols.append(f"{cache}_delta")
    writer = csv.writer(buffer, lineterminator="\n")
    writer.writerow(cols)
    for a in apps:
        writer.writerow([round(a[k], 8) if isinstance(a[k], float) else a[k] for k in cols])
    return buffer.getvalue()


def results_md(apps):
    lines = [
        "# StorePack 0.6.0 与直接 Zstd 19 · 100 款 Android 应用",
        "",
        "[下载量](#下载量) · [还原耗时](#还原耗时) · [内存与 CPU](#内存与-cpu) · "
        "[结果 CSV](results.csv) · [样本清单](cases.csv) · [测量方法](../README.md)",
        "",
        ""
        "时间和资源占用均取同一应用、同一方案、同一缓存状态下六次正式测量的中位数。",
        "",
        "## 下载量",
        "",
        "单位为 MiB。节省率按 `1 − APKR / Zstd` 计算。DEFLATE 占比按 ZIP 条目压缩后的负载字节计算，"
        "排除 ZIP 头、签名块和间隙。总计行用未取整的字节数计算。",
        "",
        "| 编号 | 应用 | 版本 | 原 APK | 直接 Zstd | StorePack | 节省率 | DEFLATE 占比 |",
        "| ---: | --- | --- | ---: | ---: | ---: | ---: | ---: |",
    ]
    for a in apps:
        lines.append(f"| {a['id']} | {a['name']} | {a['version']} | {a['apk_bytes']/MIB:.2f} | "
                     f"{a['zstd_bytes']/MIB:.2f} | {a['apkr_bytes']/MIB:.2f} | {a['saving']:.2%} | "
                     f"{a['deflate_bytes']/a['payload_bytes']:.2%} |")
    zstd, apkr = total(apps, "zstd_bytes"), total(apps, "apkr_bytes")
    lines += [
        f"| | **合计** | | {total(apps, 'apk_bytes')/MIB:,.2f} | {zstd/MIB:,.2f} | "
        f"{apkr/MIB:,.2f} | **{1-apkr/zstd:.2%}** | "
        f"{total(apps, 'deflate_bytes')/total(apps, 'payload_bytes'):.2%} |",
        "",
        "## 还原耗时",
        "",
        "单位为 ms。计时从打开输入和输出到写完最后一个 APK 字节。差值为 StorePack 耗时减去直接 Zstd 耗时。",
        "",
        "| 编号 | 应用 | 冷读 Zstd | 冷读 StorePack | 冷读差值 | 热读 Zstd | 热读 StorePack | 热读差值 |",
        "| ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: |",
    ]
    for a in apps:
        times = " | ".join(f"{a[c+'_zstd_restore_ms']:.2f} | {a[c+'_v6_restore_ms']:.2f} | "
                           f"{a[c+'_delta']:+.2f}" for c in CACHES)
        lines.append(f"| {a['id']} | {a['name']} | {times} |")
    lines += [
        "",
        "## 内存与 CPU",
        "",
        "每格按 **直接 Zstd / StorePack** 排列。峰值 RSS 单位为 MiB。峰值 CPU 取进程所有线程在连续 20 ms 内"
        "的最高合计占用率，100% 代表占满一个逻辑核。[首写、刷盘、平均 CPU 与其他指标](results.csv)",
        "",
        "| 编号 | 应用 | 冷读峰值 RSS | 热读峰值 RSS | 冷读峰值 CPU | 热读峰值 CPU |",
        "| ---: | --- | ---: | ---: | ---: | ---: |",
    ]
    for a in apps:
        values = []
        for key, div, fmt in (("rss_kib", 1024, ".2f"), ("peak_cpu_pct_20ms", 100, ".1%")):
            for cache in CACHES:
                values.append(" / ".join(format(a[f"{cache}_{c}_{key}"]/div, fmt) for c in METHODS))
        lines.append(f"| {a['id']} | {a['name']} | " + " | ".join(values) + " |")
    return "\n".join(lines) + "\n"
