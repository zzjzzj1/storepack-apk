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
METHODS = ("zstd", "file", "stream")
VARIANTS = {"original": "原签名包", "stored": "DEX/SO 免压缩模拟包"}
DEVICES = ("redmi", "vivo", "oneplus")
APP_COUNT = 100
MANIFEST = (ROOT / "Cargo.toml").read_text(encoding="utf-8")
RELEASE = re.search(r'^version\s*=\s*"([^"]+)"', MANIFEST, re.M).group(1)


def require(condition, message):
    if not condition:
        raise ValueError(message)


def records(filename, digest):
    content = (HERE / filename).read_bytes()
    require(hashlib.sha256(content).hexdigest() == digest, f"Digest mismatch: {filename}")
    return list(csv.DictReader(io.StringIO(content.decode("utf-8"))))


def validate_run(r, app, config, mode):
    method = r["method"]
    n = app[("zstd" if method == "zstd" else mode) + "_bytes"]
    pages = (n + config["page_size"] - 1) // config["page_size"]
    workers = 1 if method == "zstd" else config["workers"]
    budget = str(config["budget_mib"])
    if method == "zstd":
        budget = "0" if mode == "o1" else "-"
    context = f"{r['device']}/{app['variant']}/{app['package']}/{r['round']}/{r['cache']}/{method}"
    require(int(r["input_bytes"]) == n and int(r["output_bytes"]) == app["apk_bytes"]
            and r["byte_compared"] == "True", context)
    require(int(r["threads"]) == workers and r["buffer_mib"] == budget, context)
    require(int(r["total_pages"]) == pages and
            int(r["resident_pages"]) == (0 if r["cache"] == "cold" else pages), context)
    require(r["thermal_start"] == r["thermal_end"] == "0"
            and r["online"] == r["allowed"] == "0-7"
            and all(0 < float(r[k]) < 42 for k in ("battery_c", "end_battery_c"))
            and all(0 < int(r[k]) <= 255 and int(r[k]) & 0xf0
                    for k in ("start_mask", "end_mask")), context)
    elapsed = int(r["boot_end_ns"]) - int(r["boot_start_ns"])
    require(0 < int(r["restore_ns"]) <= elapsed
            and 0 < int(r["process_cpu_ns"]) <= 8 * elapsed, context)


def measure(rows, app, config, mode="o2"):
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
                validate_run(r, app, config, mode)
                samples[cache, r["method"]].append(r)
        require(orders["cold"][-1] == orders["warm"][-1][::-1], name)

    stats = {}
    for cache in CACHES:
        require(sorted(orders[cache]) == sorted(permutations(METHODS)), name)
        for method in METHODS:
            runs = samples[cache, method]
            require(len(runs) == config["rounds"], name)
            times = [int(r["restore_ns"]) for r in runs]
            stats[cache, method] = median(times) / 1_000_000
    return stats


def configurations():
    cfg = json.loads((HERE / "run.json").read_text(encoding="utf-8"))
    require(tuple(cfg["devices"]) == DEVICES and cfg["variants"] == list(VARIANTS),
            "Wrong benchmark devices or input variants")
    require((cfg["initial_mib"], cfg["structured_mib"], cfg["abi"]) == (40, 100, "arm64-v8a"),
            "Wrong automatic budget or ABI")
    require(cfg["methods"] == {"zstd": "ZstdInputStreamNoFinalizer",
                               "file": "StorePack.restoreFile", "stream": "StorePack.restore"},
            "Unexpected decoder methods")
    require((cfg["zstd"], cfg["zstd_jni"], cfg["level"], cfg["workers"], cfg["budget_mib"],
             cfg["rounds"], cfg["page_size"], cfg["runner"]) ==
            ("1.5.7", "1.5.7-12", 19, 4, "auto", 6, 4096, "app_process64"),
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
    return cfg


def validate_cases(cases):
    ids = [str(i) for i in range(1, APP_COUNT + 1)]
    require(list(cases) == [(i, v) for i in ids for v in VARIANTS], "Missing input pairs")
    require(len({a["package"] for a in cases.values()}) == APP_COUNT, "Duplicate package")
    require(len({a["apk_sha256"] for a in cases.values()}) == 2 * APP_COUNT, "Duplicate APK")
    for a in cases.values():
        name = a["package"]
        for field in ("apk", "zstd", "o1", "o2"):
            require(re.fullmatch(r"[0-9a-f]{64}", a[field + "_sha256"]), name)
            require(int(a[field + "_bytes"]) > 0, name)
        for k in ("apk_bytes", "zstd_bytes", "o2_bytes", "o1_bytes", "code_plain_bytes",
                  "code_bytes", "dex_count", "so_count", "deflated_code", "o1_frames",
                  "o2_frames", "structured_entries", "structured_stored_entries", "zstd_window"):
            a[k] = int(a[k])
        entries = a["dex_count"] + a["so_count"]
        require(0 <= a["structured_stored_entries"] <= a["structured_entries"] <= entries
                and a["structured_stored_entries"] <= entries - a["deflated_code"]
                and a["structured_entries"] - a["structured_stored_entries"] <= a["deflated_code"]
                and 0 <= a["deflated_code"] <= entries and 0 < a["code_bytes"] <= a["apk_bytes"]
                and 0 < a["zstd_window"] <= 8 * MIB, name)
    for index in ids:
        a, b = (cases[index, v] for v in VARIANTS)
        require(all(a[k] == b[k] for k in ("name", "package", "version", "version_code",
                                           "abi", "dex_count", "so_count", "code_plain_bytes"))
                and a["deflated_code"] > 0 and b["deflated_code"] == 0
                and b["code_bytes"] == b["code_plain_bytes"]
                and b["apk_bytes"] - a["apk_bytes"] == b["code_bytes"] - a["code_bytes"]
                and b["structured_entries"] == b["structured_stored_entries"], a["name"])


def validate_splits(cases, devices, parts, checks):
    """Rebuild the ranges sent to the phones and validate every complete output."""
    groups = defaultdict(list)
    for part in parts:
        groups[part["id"], part["variant"], part["mode"]].append(part)
    expected = {}
    for key, a in cases.items():
        for mode in ("o1", "o2"):
            subset = groups[(*key, mode)]
            n = min(4, a[mode + "_frames"])
            require(len(subset) == n and n > 0, f"Part count {key} {mode}")
            source, out, frames = 16, 0, 0
            ranges = hashlib.sha256()
            for i, p in enumerate(subset):
                length, payload, count = (int(p[k]) for k in ("apk_bytes", "source_length", "frames"))
                require(int(p["index"]) == i and int(p["apk_offset"]) == out
                        and int(p["source_offset"]) == source and min(length, payload, count) > 0
                        and int(p["apkr_bytes"]) == payload + 16
                        and re.fullmatch(r"[0-9a-f]{64}", p["sha256"]), f"Invalid part {key}/{i}")
                ranges.update(f"{out} {length} {source} {payload} {p['sha256']}\n".encode("ascii"))
                source += payload
                out += length
                frames += count
            require((out, source, frames) ==
                    (a["apk_bytes"], a[mode + "_bytes"], a[mode + "_frames"]), key)
            for dev in devices:
                expected[(dev, *key, mode)] = (n, out, ranges.hexdigest())
    require(len(groups) == 2 * len(cases), "Unknown split type")
    for row in checks:
        mode = row["mode"]
        key = (row["device"], row["id"], row["variant"], mode)
        require(key in expected, f"Unexpected or duplicate check {key}")
        require(expected.pop(key) ==
                (int(row["parts"]), int(row["output_bytes"]), row["ranges_sha256"]), key)
        require(row["input_hashes_match"] == row["parts_match_cli"] == row["byte_compared"] == "True"
                and int(row["whole_stream"]) == int(row["whole_file"]) == int(mode == "o1")
                and row["ordered_stream"] == row["stream_to_file"] == row["file_to_file"] == "1", key)
    require(not expected, "Missing regression checks")


def load():
    cfg = configurations()

    def read(name):
        return records(name, cfg["records_sha256"][name])

    rows = read("cases.csv")
    cases = {(r["id"], r["variant"]): r for r in rows}
    require(len(cases) == len(rows), "Duplicate input variant")
    validate_cases(cases)
    validate_splits(cases, cfg["devices"], read("parts.csv"), read("checks.csv"))
    groups = defaultdict(list)
    end = defaultdict(int)
    sequence = defaultdict(list)
    for row in read("trials.csv"):
        device = row["device"]
        key = (row["id"], row["variant"])
        require(device in cfg["devices"] and key in cases and int(row["boot_start_ns"]) >= end[device],
                f"Unknown or overlapping measurement {device}/{key}")
        end[device] = int(row["boot_end_ns"])
        groups[(device, *key)].append(row)
        sequence[device, row["id"]].append(row["variant"])
    for device in cfg["devices"]:
        for k, a in cases.items():
            a[device] = measure(groups[(device, *k)], a, cfg)
        for index in {k[0] for k in cases}:
            order = sequence[device, index]
            # Each pair of method triples covers both inputs, one cache state per input.
            for pos in range(0, len(order), 6):
                require(sorted(order[pos:pos+6]) == sorted(list(VARIANTS) * 3)
                        and order[pos:pos+3] == [order[pos]] * 3, f"Interleaving {device}/{index}")
    return cfg, {v: [a for a in cases.values() if a["variant"] == v] for v in VARIANTS}


def load_o1(original, cfg):
    """Keep each O1 measurement paired with its own Zstd run, even on shared devices."""
    source = json.loads((HERE / "o1/run.json").read_text(encoding="utf-8"))
    require(tuple(source["devices"]) == DEVICES
            and all(source[k] == cfg[k] for k in ("zstd", "zstd_jni", "zstd_aar_sha256", "level",
                                                  "rounds", "workers", "abi", "page_size",
                                                  "runner", "methods")), "Invalid O1 benchmark source")
    # Each O1 result retains the SDK and budget used by its own driver.
    versions = {d: info["sdk_version"] for d, info in source["devices"].items()}
    require(versions == {"redmi": "0.7.1", "vivo": RELEASE, "oneplus": "0.7.1"}
            and set(source["builds"]) == set(versions.values()), "Wrong O1 device/SDK mapping")
    for device, info in source["devices"].items():
        require(all(info[k] == cfg["devices"][device][k] for k in ("name", "model", "android")),
                f"Device identity mismatch for {device}")
    legacy, current = source["builds"]["0.7.1"], source["builds"][RELEASE]
    require(legacy["budget_mib"] == 40 and re.fullmatch(r"[0-9a-f]{40}", legacy["source_commit"]),
            "Invalid O1 reference build")
    require(all(current[k] == cfg[k] for k in ("budget_mib", "initial_mib", "storepack_aar_sha256",
                                                "benchmark_sha256", "device_files_sha256")),
            "O1 and O2 drivers differ for the current SDK")
    rows = records("o1/cases.csv", source["case_manifest_sha256"])
    require(len(rows) == len(original), "Wrong O1 case count")
    apps = {}
    for r, a in zip(rows, original):
        require(all(r[k] == a[k] for k in ("id", "package", "version", "version_code", "name"))
                and all(r[old + "_sha256"] == a[curr + "_sha256"]
                        and int(r[old + "_bytes"]) == a[curr + "_bytes"]
                        for old, curr in (("apk", "apk"), ("zstd", "zstd"), ("apkr", "o1"))),
                f"O1 input mismatch for {a['package']}")
        apps[r["id"]] = {k: v for k, v in a.items() if k not in cfg["devices"]}
    samples = defaultdict(list)
    end = defaultdict(int)
    for r in records("o1/trials.csv", source["trials_sha256"]):
        d = r["device"]
        require(d in source["devices"] and r["id"] in apps and int(r["boot_start_ns"]) >= end[d],
                "Unknown or overlapping O1 measurement")
        end[d] = int(r["boot_end_ns"])
        samples[d, r["id"]].append(r)
    for d, version in versions.items():
        run = {**source, **source["builds"][version]}
        for index, a in apps.items():
            a[d] = measure(samples[d, index], a, run, "o1")
    return source, {"original": list(apps.values())}


def per100(apps, device, cache, method):
    total = math.fsum(a[device][cache, method] for a in apps)
    return total * 100 * MIB / sum(a["apk_bytes"] for a in apps)


def totals(apps, mode="o2"):
    return [sum(app[k] for app in apps) for k in ("apk_bytes", "zstd_bytes", mode + "_bytes")]


def intro(cfg, groups):
    original, direct, o1 = totals(groups["original"], "o1")
    _, _, o2 = totals(groups["original"])
    stored = groups["stored"]
    _, z_mock, o_mock = totals(stored)
    faster = sum(all(app[d][cache, "file"] < app[d][cache, "zstd"]
                     for d in cfg["devices"] for cache in CACHES) for app in stored)
    return (
        "StorePack APK 是面向 Android 应用商店全量分发的无损压缩库。"
        "服务端把已签名的 APK 打包为 `.apkr`，客户端支持**边下载边还原、多线程解码和顺序流式写入**，"
        "可直接写入文件或 Android 安装会话。还原结果与原签名 APK 逐字节一致。\n\n"
        f"在抖音、微信、支付宝、淘宝等 **{APP_COUNT} 款主流应用**上，相比直接 Zstd 19，"
        f"默认模式 **O1 少传 {1-o1/direct:.2%}**，**O2 少传 {1-o2/direct:.2%}**。"
        f"相比原签名 APK，下载总量分别减少 {1-o1/original:.2%} 和 {1-o2/original:.2%}。"
        "详见[包体和真机还原耗时](#真机基准)。\n\n"
        "> **DEX 已免压缩（ZIP STORED）的应用，建议直接使用 O2。** 如果 SO 也免压缩，"
        "客户端可以跳过这两类条目的 DEFLATE 重建，沿用整包下载流程，"
        "用 [`restoreFile`](#1-restorefile-还原到本地-apk) 还原到本地 APK。\n>\n"
        f"> 在 {len(stored)} 款 DEX 和 SO 均免压缩的模拟包上，O2 比直接 Zstd 19 少传 **{1-o_mock/z_mock:.2%}**。"
        f"其中 **{faster}/{len(stored)} 款**在三台手机的冷读和热读测试中，"
        "O2 文件还原（4 线程）的耗时中位数均低于 Zstd JNI（单线程）。"
        "这一速度结论仅适用于文件接口。"
    )


def benefits(cfg, groups, o1_cfg, o1_groups):
    apps = groups["original"]
    orig, direct, _ = totals(apps)
    z = 100 * direct / orig
    shipments, installs = 165_200_000, 30
    downloads = shipments * installs
    lines = [
        "以已使用 Zstd 19 的商店为例，按原签名包组的总字节数折算，每分发 100 MiB APK，"
        f"直接 Zstd 需传输 {z:.2f} MiB。", "",
        "[小米 2025 年报](https://ir.mi.com/system/files-encrypted/nasdaq_kms/assets/2026/04/28/5-29-08/Xiaomi%202025%20AR_EN.pdf#page=14)"
        f"披露其全球智能手机出货量为 {shipments / 1e8:.3f} 亿台。以此为规模参考，假设每台新机安装 {installs} 款应用，"
        f"平均原包为 100 MiB，全年共 {downloads / 1e8:.2f} 亿次全量下载。只计新增设备，未计存量设备的新装、重装和升级。", "",
        "| 模式 | 每次下载 | 每次少传 | 每年少传 | 按流量年省 | 按峰值带宽年省 |",
        "| --- | ---: | ---: | ---: | ---: | ---: |",
    ]
    pairs = [("o1", o1_cfg, o1_groups["original"]), ("o2", cfg, apps)]
    for mode, _, group in pairs:
        size = 100 * totals(group, mode)[2] / orig
        annual = (z - size) * downloads
        traffic = annual / 1024 * 0.11
        peak = annual * MIB * 8 / (365 * 86400 * 1e6) * 2 * 0.48 * 365
        lines.append(f"| {mode.upper()} | {size:.2f} MiB | {z-size:.2f} MiB | {annual/2**30:.2f} PiB | "
                     f"**{traffic/1e4:,.0f} 万元** | **{peak/1e4:,.0f} 万元** |")
    lines += [
        "", "流量单价假设为 0.11 元/GiB。峰值带宽单价假设为 0.48 元/(Mbps·天)，峰值降幅为平均降幅的 2 倍。"
        "两种计费方式的收益不能相加。实际收益取决于应用构成、商店覆盖率和计费合同。", "",
        "### 下载与还原用时", "",
        "以 100 MiB 原签名 APK 为例，按固定网速先下载再还原，分别采用[各组真机冷读耗时](#真机基准)。"
        "括号内为相对同行 Zstd 的缩短比例，负值表示总用时增加。", "",
        "| 模式 | 设备 | 网速 | Zstd JNI | 文件还原 | 流式还原 |",
        "| --- | --- | ---: | ---: | ---: | ---: |",
    ]
    for mode, run, group in pairs:
        size = 100 * totals(group, mode)[2] / orig
        for key, d in run["devices"].items():
            for speed in (5, 10):
                seconds = [(z if m == "zstd" else size) / speed + per100(group, key, "cold", m) / 1000
                           for m in METHODS]
                summary = " | ".join(f"{t:.2f} s（{1-t/seconds[0]:.2%}）" for t in seconds[1:])
                lines.append(f"| {mode.upper()} | {d['name']} | {speed} MiB/s | {seconds[0]:.2f} s | {summary} |")
    lines.extend(["", "上表只估算整包下载后再还原的用时，不含网络波动、系统安装和首次启动。"
                  "对需要重建 DEFLATE 压缩流的 O2 包，推荐[分片下载，边下载边还原](#3-分段还原)。"
                  "分片模式下网络传输和解码可以重叠，实际用时需在商店下载链路中测量。"])
    return "\n".join(lines)


def size_table(groups):
    lines = ["| 输入 | 原 APK | 直接 Zstd 19 | O1 | O2 | O2 比 O1 少传 |",
             "| --- | ---: | ---: | ---: | ---: | ---: |"]
    counts = []
    for v, apps in groups.items():
        apk, z, o2 = totals(apps)
        o1 = totals(apps, "o1")[2]
        lines.append(f"| {VARIANTS[v]} | {apk/2**30:.2f} GiB | {z/2**30:.2f} GiB | "
                     f"{o1/2**30:.2f} GiB（**{1-o1/z:.2%}**） | {o2/2**30:.2f} GiB（**{1-o2/z:.2%}**） | "
                     f"**{1-o2/o1:.2%}** |")
        n1, n2 = (sum(a[mode + "_bytes"] < a["zstd_bytes"] for a in apps) for mode in ("o1", "o2"))
        if n1 == n2 == len(apps):
            counts.append(f"{len(apps)} 款{VARIANTS[v]}的 O1 和 O2 包均小于直接 Zstd。")
        else:
            counts.append(f"{VARIANTS[v]}组中，O1 和 O2 分别有 {n1} 款和 {n2} 款小于直接 Zstd。")
    return lines + ["", "括号内为相对同组直接 Zstd 19 的下载降幅。" + "".join(counts)]


def timing_table(cfg, apps, mode):
    lines = [f"| 设备 | 缓存 | Zstd JNI | {mode} 文件 | 文件差值 | {mode} 流式 | 流式差值 |",
             "| --- | --- | ---: | ---: | ---: | ---: | ---: |"]
    for device in DEVICES:
        name = cfg["devices"][device]["name"]
        for cache, label in CACHES.items():
            z, f, s = (per100(apps, device, cache, m) for m in METHODS)
            lines.append(f"| {name} | {label} | {z:,.2f} | {f:,.2f} | {f-z:+,.2f} | "
                         f"{s:,.2f} | {s-z:+,.2f} |")
    return lines


def elapsed_table(cfg, groups, caches):
    lines = ["| 输入 | 设备 | 缓存 | Zstd JNI | O2 文件 | O2 流式 |",
             "| --- | --- | --- | ---: | ---: | ---: |"]
    for v, apps in groups.items():
        for key, d in cfg["devices"].items():
            for cache in caches:
                times = " | ".join(f"{per100(apps, key, cache, m):,.0f}" for m in METHODS)
                lines.append(f"| {VARIANTS[v]} | {d['name']} | {CACHES[cache]} | {times} |")
    return lines


def stored_comparison(cfg, groups):
    apps = groups["stored"]

    def compare(device, method):
        direct = per100(apps, device, "cold", "zstd")
        delta = per100(apps, device, "cold", method) / direct - 1
        return f"{'缩短' if delta < 0 else '增加'} {abs(delta):.1%}"

    details = "。".join(
        f"{d['name']} 的文件还原耗时{compare(key, 'file')}，流式还原耗时{compare(key, 'stream')}"
        for key, d in cfg["devices"].items()
    )
    return ("**DEX 已免压缩的应用，建议优先使用 O2。** 本组模拟包同时将 DEX 和 SO 设为 ZIP STORED，"
            "可跳过这两类条目的 DEFLATE 重建。与同组 Zstd JNI 的冷读耗时相比，" + details +
            "。若只有 DEX 免压缩，仍需考虑 SO 的重建耗时。")


def result_links(cfg, mode):
    directory = "benchmarks/android" + ("/o1" if mode == "O1" else "")
    links = [f"[{d['name']} 明细]({directory}/{k}.md)" for k, d in cfg["devices"].items()]
    links += [f"[{mode} 逐应用结果]({directory}/results.csv)", f"[{mode} 逐轮计时]({directory}/trials.csv)"]
    return " · ".join(links)


def benchmark(cfg, groups, o1_cfg, o1_groups):
    rows = groups["original"]
    converted = sum(a["deflated_code"] for a in rows)
    count = sum(a["dex_count"] + a["so_count"] for a in rows)
    trials = APP_COUNT * len(groups) * len(cfg["devices"]) * len(METHODS) * len(CACHES) * cfg["rounds"]
    checks = APP_COUNT * len(groups) * len(cfg["devices"]) * 8
    source = f"{REPO}/tree/{o1_cfg['builds']['0.7.1']['source_commit']}/benchmarks/android"
    o1_trials = len(o1_groups["original"]) * len(DEVICES) * len(METHODS) * len(CACHES) * o1_cfg["rounds"]
    lines = [
        f"同一批 **{APP_COUNT} 款主流应用**在三台手机上完成 O1 和 O2 测试。"
        "按本次测试的还原性能，REDMI K80 Ultra、vivo S15 Pro 和一加 6T 分别代表高、中、低三档。"
        f"共完成 **{o1_trials+trials:,} 次交错计时**和 **{checks:,} 次独立回归**，所有输出均与对应输入逐字节一致。", "",
        f"- **原签名包**保留开发者提交的 ZIP 布局。共 {count:,} 个 DEX 和 SO 条目，"
        f"其中 {converted:,} 个采用 DEFLATE，{count-converted:,} 个采用 STORED。",
        "- **免压缩模拟包**将同一批应用的 DEX 和 SO 改为 ZIP STORED，其他条目的负载保持不变。"
        "模拟包仅用于测量和字节比对，未重新签名，不用于安装。", "",
        "### 下载量", "", *size_table(groups), "",
        "按每款应用各下载一次汇总。分发时如另行拆片，还要计入分片头和清单。"
        "[逐应用包体与节省比例](benchmarks/android/sizes.md)", "",
        "### 每 100 MiB 输出的还原耗时", "",
        "单位为毫秒。"
        "每台设备、应用、输入、接口和缓存状态各测 6 次，先取中位数，再按该组还原后的总字节数折算。"
        f"O1 和 O2 分别与 Zstd JNI {cfg['zstd_jni']} 交错运行。**每种模式只与同行的 Zstd 对照比较**。"
        "同一台设备在不同组的 Zstd 基线也可能不同。差值为 StorePack 耗时减去同组 Zstd 耗时。", "",
        "#### O1 · 原签名包", "",
        f"共 **{o1_trials:,} 次交错计时**。vivo S15 Pro 使用 SDK {RELEASE}，"
        f"REDMI K80 Ultra 和一加 6T 使用 [SDK 0.7.1 实测数据]({source})。"
        "三台设备的原签名 APK、直接 Zstd 和 O1 输入逐一核对过 SHA-256。", "",
        *timing_table(o1_cfg, o1_groups["original"], "O1"), "", result_links(o1_cfg, "O1"), "",
        "#### O2 · 原签名包", "",
        f"两种输入均使用同一份 [Android SDK {RELEASE} AAR](android/demo/libs/storepack-android-{RELEASE}.aar)，"
        f"各完成 **{trials//len(groups):,} 次交错计时**。", "",
        *timing_table(cfg, groups["original"], "O2"), "",
        "#### O2 · DEX/SO 免压缩模拟包", "",
        *timing_table(cfg, groups["stored"], "O2"), "",
        stored_comparison(cfg, groups), "", result_links(cfg, "O2"), "",
        "文件接口 `restoreFile` 并行写入目标偏移，流式接口 `restore` 按原顺序写出。"
        "两者均使用 4 个工作线程。Zstd JNI 单线程解码单帧文件。"
        "计时包含本地打开、还原、写入和关闭，不含下载、预置缓存、强制刷盘、比对和安装。"
        "[测试方法与数据](benchmarks/android/)", "",
        "### 内存占用", "",
        "**增量内存测试中。** 将以每次还原前的进程内存为基线，分别统计 Zstd JNI、O1、O2 的峰值增量。"
        "[分包预算](#分包预算)只约束在途分包缓冲，不能用作实测内存增量。",
    ]
    return "\n".join(lines)


def sizes(groups):
    lines = ["# APK 下载大小", "",
             "[基准说明](README.md) · [输入清单](cases.csv) · [真机汇总](../../README.md#真机基准)", "",
             *size_table(groups), "",
             "逐应用表内大小以 MiB 计。O1、O2 的降幅分别与同一输入直接 Zstd 19 的大小比较。"
             "免压缩组只改动 DEX 和 SO 的存储方式及必要的 ZIP 元数据。模拟包不用于安装。", "",
             "## O2 对 DEX 和 SO 的处理情况", "",
             "| 输入 | DEX 和 SO 条目数 | 采用结构变换 | 其中需要重建 DEFLATE | 其中直接还原 STORED |",
             "| --- | ---: | ---: | ---: | ---: |"]
    for v, apps in groups.items():
        entries = sum(a["dex_count"] + a["so_count"] for a in apps)
        changed = sum(a["structured_entries"] for a in apps)
        stored = sum(a["structured_stored_entries"] for a in apps)
        lines.append(f"| {VARIANTS[v]} | {entries:,} | {changed:,} | {changed-stored:,} | {stored:,} |")
    lines += ["", "条目数按文件后缀统计。结构变换数量来自 CLI 的 `structured_entries`，"
              "包括帧内分段的条目。原负载直接交给 Zstd 的条目不计入结构变换。"]
    for v, apps in groups.items():
        lines += ["", f"## {VARIANTS[v]}", "",
                  "| # | 应用 | 版本 | APK | Zstd 19 | O1 | O1 降幅 | O2 | O2 降幅 | O2 较 O1 降幅 |",
                  "| ---: | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |"]
        for a in apps:
            apk, z, o1, o2 = (a[k + "_bytes"] / MIB for k in ("apk", "zstd", "o1", "o2"))
            lines.append(f"| {a['id']} | {a['name']} | {a['version']} | {apk:.2f} | "
                         f"{z:.2f} | {o1:.2f} | {1-o1/z:.2%} | {o2:.2f} | {1-o2/z:.2%} | {1-o2/o1:.2%} |")
    return "\n".join(lines) + "\n"


def phone_table(key, info, groups, mode):
    prefix = "../" if mode == "o1" else ""
    sdk = info.get("sdk_version", RELEASE)
    lines = [f"# {mode.upper()} · {info['name']} · 还原耗时", "",
             f"[基准说明]({prefix}README.md) · [下载大小]({prefix}sizes.md) · [逐应用结果](results.csv)", "",
             f"{info['model']}，{info['soc']}，Android {info['android']}，arm64-v8a，StorePack SDK {sdk}。"
             "每项为 6 轮交错测量的耗时中位数，单位为毫秒。每行对应整份输入。"
             f"差值为 {mode.upper()} 减去 Zstd JNI，负值表示 {mode.upper()} 更快。增量内存测试中。", "",
             " · ".join(f"[{VARIANTS[v]} · {label}](#{v}-{cache})"
                        for v in groups for cache, label in CACHES.items())]
    for v, apps in groups.items():
        for cache, label in CACHES.items():
            lines += ["", f'<a id="{v}-{cache}"></a>', "", f"## {VARIANTS[v]} · {label}", "",
                      f"| # | 应用 | Zstd JNI | {mode.upper()} 文件 | 文件差值 | {mode.upper()} 流式 | 流式差值 |",
                      "| ---: | --- | ---: | ---: | ---: | ---: | ---: |"]
            for a in apps:
                z, f, s = (a[key][cache, m] for m in METHODS)
                lines.append(f"| {a['id']} | {a['name']} | {z:.1f} | {f:.1f} | {f-z:+.1f} | "
                             f"{s:.1f} | {s-z:+.1f} |")
    return "\n".join(lines) + "\n"


def csv_table(cfg, groups, mode):
    apps = [a for group in groups.values() for a in group]
    out = io.StringIO()
    writer = csv.writer(out, lineterminator="\n")
    writer.writerow(["device", "id", "variant", "name", "package", "version", "cache", "apk_bytes",
                     "zstd_bytes", mode + "_bytes", "saved_bytes", "saving_pct",
                     "zstd_ms", "file_ms", "stream_ms", "file_extra_ms", "stream_extra_ms"])
    for key in cfg["devices"]:
        for a in apps:
            for cache in CACHES:
                z, f, s = (a[key][cache, m] for m in METHODS)
                size = a[mode + "_bytes"]
                saved = a["zstd_bytes"] - size
                writer.writerow([
                    key, a["id"], a["variant"], a["name"], a["package"], a["version"], cache,
                    a["apk_bytes"], a["zstd_bytes"], size, saved, f"{100*saved/a['zstd_bytes']:.6f}",
                    *(f"{ms:.7f}" for ms in (z, f, s, f-z, s-z)),
                ])
    return out.getvalue()


def release_notes(cfg, groups):
    tag = f"v{RELEASE}"
    tree = f"{REPO}/tree/{tag}"
    blob = f"{REPO}/blob/{tag}"
    readme = f"{blob}/README.md"
    assets = f"{REPO}/releases/download/{tag}"
    aar = f"{assets}/storepack-android-{RELEASE}.aar"
    _, z, o = totals(groups["original"])
    o1 = totals(groups["original"], "o1")[2]
    _, mz, mo = totals(groups["stored"])
    lines = [
        f"StorePack APK {RELEASE} 面向 Android 应用商店的全量分发。服务端可选 O1 或 O2，"
        "客户端可边下载边还原，输出与原签名 APK 逐字节一致。", "",
        "## O2 的压缩效果", "",
        f"在同一批 {APP_COUNT} 款主流应用的原签名包上，O2 比直接 Zstd 19 少传 **{1-o/z:.2%}**，比 O1 少传 **{1-o/o1:.2%}**。"
        f"将 DEX 和 SO 改为 ZIP STORED 后，O2 相对该组自己的 Zstd 基准少传 **{1-mo/mz:.2%}**。"
        "模拟包只用于测试，不用于安装。", "", *size_table(groups), "",
        "O2 对 DEX 字符串、索引和指令分列，对 ARM64 SO 归一化分支目标并分离地址和立即数。"
        "ZIP DEFLATE 条目需要额外重建压缩流，STORED 条目可直接恢复明文。"
        "其他资源沿用 O1。大条目可以在一个 Zstd 帧内逐段还原。", "",
        "下表按每 100 MiB 还原输出折算冷读耗时，单位为毫秒。"
        "三台设备均使用本次发布的 AAR，文件和流式接口各使用 4 个工作线程。", "",
        *elapsed_table(cfg, groups, ["cold"]), "",
        stored_comparison(cfg, groups), "",
        f"[O2 原理与开源参考]({blob}/docs/o2.md) · [下载量明细]({blob}/benchmarks/android/sizes.md) · "
        f"[O1 和 O2 真机耗时]({REPO}#真机基准) · [测试方法]({REPO}/tree/main/benchmarks/android)", "",
        "**增量内存测试中。**", "",
        "## Android SDK 与分段还原", "",
        f"[下载 AAR]({aar}) · [SHA-256]({aar}.sha256) · [接入文档]({tree}/android) · "
        f"[Demo 源码]({tree}/android/demo)", "",
        "同一份 AAR 支持 Android 7.0 及以上的 `armeabi-v7a` 和 `arm64-v8a`。", "",
        "- **整包下载。** 希望保留现有下载链路的商店可选 O1。DEX 已免压缩时建议直接选 O2。下载完成后，用 `restoreFile` 还原为本地文件，或用 `restore` 写入安装会话。",
        f"- **O2 推荐[分片下载，边下载边还原]({readme}#3-分段还原)**，尤其适合仍需重建 DEFLATE 压缩流的应用。服务端用 `split` 生成独立分片和 `manifest.json`。"
        "客户端将每片的网络响应流交给 `restoreSegment(input, workingApk, part.apkOffset)`，各片可并发写入，失败时单独重试。", "",
        "默认使用 4 个工作线程。在途分包预算从 40 MiB 开始，遇到首个结构化分包后提高至 100 MiB。"
        "显式指定的预算优先，最低为 25 MiB。该预算不等于进程峰值 RSS。", "",
        "## 命令行工具", "",
        "```sh",
        "./storepack-apk pack app.apk app.apkr -O2 --level 19",
        "./storepack-apk restore app.apkr restored.apk",
        "cmp app.apk restored.apk",
        "```", "",
        " · ".join(f"[{name}]({assets}/storepack-apk-{tag}-{platform}.tar.gz)" for name, platform in [
            ("Linux x86-64", "linux-x86_64"), ("Linux ARM64", "linux-arm64"),
            ("macOS 通用版", "macos-universal"), ("Android arm64-v8a", "android-arm64-v8a")]), "",
        f"[全部附件校验值]({assets}/SHA256SUMS) · [命令行用法]({readme}#快速开始) · "
        f"[分片清单]({readme}#服务端分片下载) · [公开语料验证]({tree}/tests/deflate)",
    ]
    return "\n".join(lines) + "\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--check", action="store_true", help="verify the committed reports")
    mode.add_argument("--write", action="store_true", help="render reports from validated measurements")
    args = parser.parse_args()
    cfg, groups = load()
    o1_cfg, o1_groups = load_o1(groups["original"], cfg)
    path = ROOT / "README.md"
    text = path.read_text(encoding="utf-8")
    for key, render in (("summary", intro), ("benefits", benefits), ("benchmark", benchmark)):
        start, end = (f"<!-- android-{key}-{p} -->" for p in ("start", "end"))
        require(text.count(start) == text.count(end) == 1 and text.index(start) < text.index(end), key)
        content = render(cfg, groups) if key == "summary" else render(cfg, groups, o1_cfg, o1_groups)
        text = text.split(start)[0] + start + "\n\n" + content + "\n\n" + end + text.split(end)[1]
    files = {path: text, HERE / "sizes.md": sizes(groups),
             ROOT / "docs/release.md": release_notes(cfg, groups)}
    for mode, directory, run, values in [("o1", HERE / "o1", o1_cfg, o1_groups),
                                          ("o2", HERE, cfg, groups)]:
        files[directory / "results.csv"] = csv_table(run, values, mode)
        for key, info in run["devices"].items():
            files[directory / f"{key}.md"] = phone_table(key, info, values, mode)
    for file, content in files.items():
        if args.write:
            file.write_text(content, encoding="utf-8")
        else:
            require(file.read_text(encoding="utf-8") == content, f"Stale benchmark: {file}")
    n = sum(len(items) for items in groups.values()) * len(cfg["devices"])
    count = n * len(METHODS) * len(CACHES) * cfg["rounds"]
    o1_count = len(o1_groups["original"]) * len(o1_cfg["devices"]) * len(METHODS) * len(CACHES) * o1_cfg["rounds"]
    print(f"Validated {APP_COUNT} apps, {len(groups)} input variants, "
          f"{count:,} O2/Zstd timings, {n * 8:,} independent checks, "
          f"{o1_count:,} O1/Zstd timings.")


if __name__ == "__main__":
    main()
