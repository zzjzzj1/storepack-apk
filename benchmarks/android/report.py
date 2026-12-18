"""Validate APK sizes and interleaved Android SDK measurements, then render the public reports."""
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


def release_aar_digest():
    """The release AAR and the SDK used for recorded timings have distinct identities."""
    libs = ROOT / "android/demo/libs"
    aar = libs / f"storepack-android-{RELEASE}.aar"
    require((libs / "storepack.version").read_text().strip() == RELEASE, "Wrong Demo SDK release")
    with zipfile.ZipFile(aar) as z:
        require(z.testzip() is None, "Corrupt release AAR")
        expected = {f"jni/{abi}/libstorepack_jni.so" for abi in ("armeabi-v7a", "arm64-v8a")}
        require({p for p in z.namelist() if p.startswith("jni/")} == expected
                and {"classes.jar", "AndroidManifest.xml", "proguard.txt"} <= set(z.namelist()),
                "Incomplete release AAR")
    return hashlib.sha256(aar.read_bytes()).hexdigest()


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
    require(cfg["sdk_version"] == "0.8.0" and re.fullmatch(r"[0-9a-f]{64}", cfg["storepack_aar_sha256"]),
            "Unexpected O2 timing source")
    java = demo / "src/main/java/io/github/zzjzzj1/storepack/demo/Benchmark.java"
    require(hashlib.sha256(java.read_bytes()).hexdigest() == cfg["benchmark_sha256"],
            "Demo timing code changed")
    require(all(re.fullmatch(r"[0-9a-f]{64}", h) for h in cfg["device_files_sha256"].values()),
            "Invalid executable digest")
    require(hashlib.sha256((HERE / "round.sh").read_bytes()).hexdigest() ==
            cfg["device_files_sha256"]["round.sh"], "Measurement script changed")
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


def load_o3(groups, cfg):
    """Bind the separate size-only run to the exact inputs used for O1/O2."""
    run = json.loads((HERE / "o3/run.json").read_text(encoding="utf-8"))
    require(run["cases_sha256"] == cfg["records_sha256"]["cases.csv"]
            and run["zstd"] == cfg["zstd"] and run["platform"] == "macos-arm64"
            and run["pack"] == {"mode": "O3", "level": 22, "frame_mib": 128, "threads": 3}
            and re.fullmatch(r"[0-9a-f]{64}", run["cli_sha256"]), "Unexpected O3 configuration")
    rows = records("o3/sizes.csv", run["sizes_sha256"])
    expected = {(a["id"], v): a for v, apps in groups.items() for a in apps}
    require(len(rows) == len(expected), "Incomplete O3 measurements")
    require(len({r["o3_sha256"] for r in rows}) == len(rows), "Duplicate O3 archive")
    for r in rows:
        key = (r["id"], r["variant"])
        require(key in expected, f"Duplicate or unknown O3 input {key}")
        a = expected.pop(key)
        baseline = ("name", "package", "version", "apk_sha256", "apk_bytes",
                    "zstd_bytes", "zstd_sha256", "o1_bytes", "o2_bytes")
        require(all(str(a[k]) == r[k] for k in baseline), f"Unmatched O3 input or baseline {key}")
        dex, so = int(r["dex_deflated"]), int(r["so_deflated"])
        require(0 <= dex <= a["dex_count"] and 0 <= so <= a["so_count"]
                and dex + so == a["deflated_code"], f"Wrong ZIP methods {key}")
        frames = int(r["o3_frames"])
        size = int(r["o3_bytes"])
        require(r["o3_exact"] == "True" and re.fullmatch(r"[0-9a-f]{64}", r["o3_sha256"])
                and 0 < frames <= math.ceil(a["apk_bytes"] / (128 * MIB))
                and size > 16 + 25 * frames, f"Invalid O3 result {key}")
        a.update(o3_bytes=size, o3_frames=frames, dex_deflated=dex, so_deflated=so)


def load_o1(original, cfg):
    """Keep each O1 measurement paired with its own Zstd run, even on shared devices."""
    source = json.loads((HERE / "o1/run.json").read_text(encoding="utf-8"))
    require(tuple(source["devices"]) == DEVICES
            and all(source[k] == cfg[k] for k in ("zstd", "zstd_jni", "zstd_aar_sha256", "level",
                                                  "rounds", "workers", "abi", "page_size",
                                                  "runner", "methods")), "Invalid O1 benchmark source")
    # Each O1 result retains the SDK and budget used by its own driver.
    versions = {d: info["sdk_version"] for d, info in source["devices"].items()}
    require(versions == {"redmi": "0.7.1", "vivo": cfg["sdk_version"], "oneplus": "0.7.1"}
            and set(source["builds"]) == set(versions.values()), "Wrong O1 device/SDK mapping")
    for device, info in source["devices"].items():
        require(all(info[k] == cfg["devices"][device][k] for k in ("name", "model", "android")),
                f"Device identity mismatch for {device}")
    legacy, shared = source["builds"]["0.7.1"], source["builds"][cfg["sdk_version"]]
    require(legacy["budget_mib"] == 40 and re.fullmatch(r"[0-9a-f]{40}", legacy["source_commit"]),
            "Invalid O1 reference build")
    require(all(shared[k] == cfg[k] for k in ("budget_mib", "initial_mib", "storepack_aar_sha256",
                                                "benchmark_sha256", "device_files_sha256")),
            "O1 and O2 drivers differ for the shared timing build")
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
    _, _, o3 = totals(groups["original"], "o3")
    stored = groups["stored"]
    _, z_mock, o_mock = totals(stored)
    faster = sum(all(app[d][cache, "file"] < app[d][cache, "zstd"]
                     for d in cfg["devices"] for cache in CACHES) for app in stored)
    return (
        "StorePack APK 是面向 Android 应用商店全量分发的无损压缩库。"
        "服务端把已签名的 APK 打包为 `.apkr`，客户端支持**边下载边还原、多线程解码和顺序流式写入**，"
        "可直接写入文件或 Android 安装会话。还原结果与原签名 APK 逐字节一致。\n\n"
        f"在抖音、微信、支付宝、淘宝等 **{APP_COUNT} 款主流应用的原签名包**上，相比直接 Zstd 19，"
        f"默认模式 **O1 少传 {1-o1/direct:.2%}**，**O2 少传 {1-o2/direct:.2%}**，"
        f"**O3 少传 {1-o3/direct:.2%}**。相比原签名 APK，三种模式的下载总量分别减少 "
        f"{1-o1/original:.2%}、{1-o2/original:.2%} 和 {1-o3/original:.2%}。"
        "详见[包体和真机还原耗时](#真机基准)。\n\n"
        "> **DEX 已免压缩（ZIP STORED）的应用，建议直接使用 O2。** 如果 SO 也免压缩，"
        "客户端可以跳过这两类条目的 DEFLATE 重建，沿用整包下载流程，"
        "用 [`restoreFile`](#1-restorefile-还原到本地-apk) 还原到本地 APK。\n>\n"
        f"> 在 {len(stored)} 款 DEX 和 SO 均免压缩的模拟包上，O2 比直接 Zstd 19 少传 **{1-o_mock/z_mock:.2%}**。"
        f"在 [SDK {cfg['sdk_version']} 的三机测试](benchmarks/android/)中，**{faster}/{len(stored)} 款**的冷读和热读场景下，"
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
    for mode in ("o1", "o2", "o3"):
        size = 100 * totals(apps, mode)[2] / orig
        annual = (z - size) * downloads
        traffic = annual / 1024 * 0.11
        peak = annual * MIB * 8 / (365 * 86400 * 1e6) * 2 * 0.48 * 365
        lines.append(f"| {mode.upper()} | {size:.2f} MiB | {z-size:.2f} MiB | {annual/2**30:.2f} PiB | "
                     f"**{traffic/1e4:,.0f} 万元** | **{peak/1e4:,.0f} 万元** |")
    lines += [
        "", "流量单价假设为 0.11 元/GiB。峰值带宽单价假设为 0.48 元/(Mbps·天)，峰值降幅为平均降幅的 2 倍。"
        "两种计费方式的收益不能相加。实际收益取决于应用构成、商店覆盖率和计费合同。", "",
        "### 下载与还原用时", "",
        "以 100 MiB 原签名 APK 为例，按固定网速先下载再还原，分别采用 [O1、O2 的真机冷读耗时](#真机基准)。"
        "括号内为相对同行 Zstd 的缩短比例，负值表示总用时增加。", "",
        "| 模式 | 设备 | 网速 | Zstd JNI | 文件还原 | 流式还原 |",
        "| --- | --- | ---: | ---: | ---: | ---: |",
    ]
    for mode, run, group in [("o1", o1_cfg, o1_groups["original"]), ("o2", cfg, apps)]:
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


def download_sizes(groups):
    """Compare whole-file bytes for the same set of inputs, never average percentages."""
    lines = ["| 分发方式 | 原签名包 | 较 Zstd 19 降幅 | DEX/SO 免压缩模拟包 | 较 Zstd 19 降幅 |",
             "| --- | ---: | ---: | ---: | ---: |"]
    modes = {"apk": "原 APK", "zstd": "直接 Zstd 19", "o1": "O1", "o2": "O2", "o3": "**O3**"}
    sums = {v: {m: sum(a[m + "_bytes"] for a in apps) for m in modes} for v, apps in groups.items()}
    for mode, label in modes.items():
        row = [label]
        for t in sums.values():
            change = f"{1-t[mode]/t['zstd']:.2%}" if mode in ("o1", "o2", "o3") else "—"
            row += [f"{t[mode]/2**30:.2f} GiB", change]
        lines.append("| " + " | ".join(row) + " |")

    lines += ["", "| 输入 | O2 较 O1 降幅 | O3 较 O2 降幅 | O3 比 O2 每款平均少传 | O3 小于 O2 |",
              "| --- | ---: | ---: | ---: | ---: |"]
    counts = []
    for v, apps in groups.items():
        t = sums[v]
        n = sum(a["o3_bytes"] < a["o2_bytes"] for a in apps)
        lines.append(f"| {VARIANTS[v]} | {1-t['o2']/t['o1']:.2%} | **{1-t['o3']/t['o2']:.2%}** | "
                     f"{(t['o2']-t['o3'])/len(apps)/MIB:.2f} MiB | {n}/{len(apps)} |")
        wins = [sum(a[m + "_bytes"] < a["zstd_bytes"] for a in apps) for m in ("o1", "o2", "o3")]
        if min(wins) == len(apps):
            counts.append(f"{len(apps)} 款{VARIANTS[v]}的 O1、O2、O3 均小于直接 Zstd 19。")
        else:
            counts.append(f"{VARIANTS[v]}中，O1、O2、O3 分别有 {wins[0]}、{wins[1]}、{wins[2]} 款小于直接 Zstd 19。")
    return lines + ["", "".join(counts), "",
                    "降幅按同组总字节数计算。O1、O2 使用 Zstd 19，O3 使用 Zstd 22，"
                    "按 128 MiB 的 APK 输出目标分组。差异包含压缩级别、分组和预测器选择的共同影响。"]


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
    dex = sum(a["dex_count"] for a in rows)
    so = sum(a["so_count"] for a in rows)
    compressed_dex = sum(a["dex_deflated"] for a in rows)
    dex_methods = "均使用 DEFLATE" if compressed_dex == dex else f"中有 {compressed_dex:,} 个使用 DEFLATE"
    compressed_so = sum(a["so_deflated"] for a in rows)
    trials = APP_COUNT * len(groups) * len(cfg["devices"]) * len(METHODS) * len(CACHES) * cfg["rounds"]
    checks = APP_COUNT * len(groups) * len(cfg["devices"]) * 8
    o1_trials = len(o1_groups["original"]) * len(DEVICES) * len(METHODS) * len(CACHES) * o1_cfg["rounds"]
    lines = [
        f"基准覆盖 **{APP_COUNT} 款主流应用**的原签名包和 DEX/SO 免压缩模拟包。"
        "三种模式均统计完整下载量。真机耗时采用[各设备对应的实测版本](benchmarks/android/)，覆盖 O1 和 O2。"
        "按本次测试的还原性能，REDMI K80 Ultra、vivo S15 Pro 和一加 6T 分别代表高、中、低三档。"
        f"共完成 **{o1_trials+trials:,} 次交错计时**和 **{checks:,} 次独立回归**，所有输出均与对应输入逐字节一致。", "",
        f"- **原签名包**保留开发者提交的 ZIP 布局。{dex:,} 个 DEX {dex_methods}。"
        f"{so:,} 个 SO 中有 {compressed_so:,} 个使用 DEFLATE，另有 {so-compressed_so:,} 个使用 STORED。",
        "- **免压缩模拟包**将同一批应用的 DEX 和 SO 改为 ZIP STORED，其他条目的负载保持不变。"
        "模拟包仅用于测量和字节比对，未重新签名，不用于安装。", "",
        "### 下载量", "", *download_sizes(groups), "",
        f"每款应用各计一次完整下载，未计入拆片后的额外包头和清单。{len(rows)*len(groups)} 份 O3 包均在 Mac 上还原，"
        "与各自的输入 APK 逐字节一致。"
        "[逐应用包体与节省比例](benchmarks/android/sizes.md) · [精确字节数](benchmarks/android/o3/sizes.csv)", "",
        "### 每 100 MiB 输出的还原耗时", "",
        "单位为毫秒。"
        "每台设备、应用、输入、接口和缓存状态各测 6 次，先取中位数，再按该组还原后的总字节数折算。"
        f"O1 和 O2 分别与 Zstd JNI {cfg['zstd_jni']} 交错运行。**每种模式只与同行的 Zstd 对照比较**。"
        "同一台设备在不同组的 Zstd 基线也可能不同。差值为 StorePack 耗时减去同组 Zstd 耗时。", "",
        "#### O1 · 原签名包", "",
        f"共 **{o1_trials:,} 次交错计时**。三台设备使用同一批原签名 APK、直接 Zstd 和 O1 输入，"
        "逐一核对 SHA-256。[设备与 SDK 版本](benchmarks/android/)", "",
        *timing_table(o1_cfg, o1_groups["original"], "O1"), "", result_links(o1_cfg, "O1"), "",
        "#### O2 · 原签名包", "",
        f"两种输入各完成 **{trials//len(groups):,} 次交错计时**。"
        f"计时使用 [SDK {cfg['sdk_version']}](benchmarks/android/run.json)，未覆盖 {RELEASE} 的大条目帧内并行调度。", "",
        *timing_table(cfg, groups["original"], "O2"), "",
        "#### O2 · DEX/SO 免压缩模拟包", "",
        *timing_table(cfg, groups["stored"], "O2"), "",
        stored_comparison(cfg, groups), "", result_links(cfg, "O2"), "",
        "文件接口 `restoreFile` 并行写入目标偏移，流式接口 `restore` 按原顺序写出。"
        "两者均使用 4 个工作线程。Zstd JNI 单线程解码单帧文件。"
        "计时包含本地打开、还原、写入和关闭，不含下载、预置缓存、强制刷盘、比对和安装。"
        "[测试方法与数据](benchmarks/android/)", "",
        "#### O3 · 真机还原耗时", "",
        "**待补充。** 原签名包与 DEX/SO 免压缩模拟包分别统计文件、流式接口的冷读和热读耗时。", "",
        "### 内存占用", "",
        "真机计时记录缺少还原前的内存基线，未列出峰值增量。"
        "[分包预算](#分包预算)只约束在途分包缓冲，不能用作实测内存增量。",
    ]
    return "\n".join(lines)


def sizes(groups):
    lines = ["# APK 下载大小", "",
             "[原签名包](#原签名包) · [免压缩模拟包](#dexso-免压缩模拟包) · [精确字节数](o3/sizes.csv) · "
             "[基准说明](README.md) · [真机汇总](../../README.md#真机基准)", "",
             *download_sizes(groups), "",
             "逐应用表内大小以 MiB 计，降幅为负表示下载量增加。原签名包保留开发者的 ZIP 布局。"
             "模拟包仅将 DEX 和 SO 改为 STORED 并更新必要的 ZIP 元数据，未重新签名，不用于安装。"
             "O3 的两组产物均在 Mac 上逐字节验证，真机还原耗时待补充。", "",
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
                  "| # | 应用 | 版本 | APK | Zstd 19 | O1 | O2 | O3 | O3 较 Zstd 19 降幅 | O3 较 O2 降幅 |",
                  "| ---: | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |"]
        details = ["<details>", "<summary>查看 O1、O2 的逐款降幅及 O3 分组情况</summary>", "",
                   "| # | 应用 | O1 较 Zstd 19 降幅 | O2 较 Zstd 19 降幅 | O2 较 O1 降幅 | O3 比 O2 少传（MiB） | O3 帧数 |",
                   "| ---: | --- | ---: | ---: | ---: | ---: | ---: |"]
        for a in apps:
            apk, z, o1, o2, o3 = (a[k + "_bytes"] / MIB for k in ("apk", "zstd", "o1", "o2", "o3"))
            lines.append(f"| {a['id']} | {a['name']} | {a['version']} | {apk:.2f} | "
                         f"{z:.2f} | {o1:.2f} | {o2:.2f} | **{o3:.2f}** | {1-o3/z:.2%} | {1-o3/o2:.2%} |")
            details.append(f"| {a['id']} | {a['name']} | {1-o1/z:.2%} | {1-o2/z:.2%} | "
                           f"{1-o2/o1:.2%} | {o2-o3:.2f} | {a['o3_frames']} |")
        lines += ["", *details, "", "</details>"]
    return "\n".join(lines) + "\n"


def phone_table(key, info, groups, mode, sdk):
    prefix = "../" if mode == "o1" else ""
    lines = [f"# {mode.upper()} · {info['name']} · 还原耗时", "",
             f"[基准说明]({prefix}README.md) · [下载大小]({prefix}sizes.md) · [逐应用结果](results.csv)", "",
             f"{info['model']}，{info['soc']}，Android {info['android']}，arm64-v8a，StorePack SDK {sdk}。"
             "每项为 6 轮交错测量的耗时中位数，单位为毫秒。每行对应整份输入。"
             f"差值为 {mode.upper()} 减去 Zstd JNI，负值表示 {mode.upper()} 更快。", "",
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


def release_notes(groups):
    tag = f"v{RELEASE}"
    tree = f"{REPO}/tree/{tag}"
    blob = f"{REPO}/blob/{tag}"
    readme = f"{blob}/README.md"
    assets = f"{REPO}/releases/download/{tag}"
    aar = f"{assets}/storepack-android-{RELEASE}.aar"
    _, z, o3 = totals(groups["original"], "o3")
    _, mz, mo3 = totals(groups["stored"], "o3")
    lines = [
        f"StorePack APK {RELEASE} 支持 O3 分组压缩和 O2 大条目帧内并行还原。"
        "服务端使用 CLI 打包，Android 客户端通过同一套文件、流式和分段接口还原签名 APK。", "",
        "## O3 下载大小", "",
        f"在 {APP_COUNT} 款主流应用上，O3 相比直接 Zstd 19，原签名包总下载量减少 **{1-o3/z:.2%}**，"
        f"DEX/SO 免压缩模拟包减少 **{1-mo3/mz:.2%}**。"
        f"两组共 {sum(map(len, groups.values()))} 份 O3 包均在 Mac 上还原并与各自的输入 APK 逐字节比对通过。"
        "模拟包仅用于测量，不用于安装。", "",
        *download_sizes(groups), "",
        f"[逐应用结果]({blob}/benchmarks/android/sizes.md) · [原始字节数]({blob}/benchmarks/android/o3/sizes.csv) · "
        f"[测试口径]({tree}/benchmarks/android)", "",
        "## 压缩与还原", "",
        f"- **[O3 分组压缩]({blob}/docs/o3.md)** 按原 APK 顺序组合记录，在帧内共享 Zstd 历史。"
        "需要重建原 DEFLATE 流的 DEX 和 ARM64 SO 可使用经典预测或上下文预测。"
        "使用 `split --parts auto` 将每个外层帧独立下发，支持按片重试。",
        f"- **[O2 大条目帧内并行]({blob}/docs/o2.md#大文件与流式还原)** 顺序解开外层 Zstd，"
        "多个工作线程并行还原大 DEX 和 SO 的内部记录。文件接口按偏移写入，流式接口按序交付。已有 O2 包无需重新制作。",
        f"- **[缓存续传]({blob}/android/README.md#断网后复用本地缓存)** 下载器可以将本地分片前缀和 HTTP 后缀拼成连续输入流，"
        "从当前片开头重放，跳过已完成并验证的分片。", "",
        "## Android SDK", "",
        f"[下载 AAR]({aar}) · [SHA-256 文件]({aar}.sha256) · [接入文档]({blob}/android/README.md) · "
        f"[续传示例]({blob}/android/examples/ResumePart.java) · [Demo]({tree}/android/demo)", "",
        f"AAR SHA-256 `{release_aar_digest()}`", "",
        "支持 Android 7.0 及以上的 `armeabi-v7a` 和 `arm64-v8a`。SDK 自动识别 O1、O2 和 O3。"
        "默认 4 个工作线程，O1、O2 结构化帧和 O3 的自动缓冲预算分别为 40、100、133 MiB，按需分配。"
        "商店应按客户端能力下发 O3。", "",
        "## 命令行工具", "",
        "```sh",
        "set -e",
        "./storepack-apk pack app.apk app.apkr -O3",
        "./storepack-apk restore app.apkr restored.apk",
        "cmp app.apk restored.apk",
        "./storepack-apk split app.apkr parts --parts auto",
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
    load_o3(groups, cfg)
    path = ROOT / "README.md"
    text = path.read_text(encoding="utf-8")
    for key, render in (("summary", intro), ("benefits", benefits), ("benchmark", benchmark)):
        start, end = (f"<!-- android-{key}-{p} -->" for p in ("start", "end"))
        require(text.count(start) == text.count(end) == 1 and text.index(start) < text.index(end), key)
        content = render(cfg, groups) if key == "summary" else render(cfg, groups, o1_cfg, o1_groups)
        text = text.split(start)[0] + start + "\n\n" + content + "\n\n" + end + text.split(end)[1]
    files = {path: text, HERE / "sizes.md": sizes(groups),
             ROOT / "docs/release.md": release_notes(groups)}
    for mode, directory, run, values in [("o1", HERE / "o1", o1_cfg, o1_groups),
                                          ("o2", HERE, cfg, groups)]:
        files[directory / "results.csv"] = csv_table(run, values, mode)
        for key, info in run["devices"].items():
            sdk = info["sdk_version"] if mode == "o1" else run["sdk_version"]
            files[directory / f"{key}.md"] = phone_table(key, info, values, mode, sdk)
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
          f"{o1_count:,} O1/Zstd timings, {APP_COUNT * len(groups)} O3 sizes.")


if __name__ == "__main__":
    main()
