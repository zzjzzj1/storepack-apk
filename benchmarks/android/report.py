#!/usr/bin/env python3
"""Check byte totals, paired warm-read trials and release documentation."""
import argparse
import csv
import hashlib
import io
import itertools
import json
import re
import statistics
import subprocess
import sys
import zipfile
from collections import defaultdict
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
REPO = "https://github.com/zzjzzj1/storepack-apk"
MIB = 1 << 20
VARIANTS = {"original": "原签名包", "stored": "DEX/SO 免压缩模拟包"}
# Timing runs and download size tests cover different SDK builds and modes.
MODES = ("o1", "o2", "o3")
SIZE_MODES = (*MODES, "o4")
BUDGET = dict(zip(MODES, (40, 100, 133)))
METHODS = ("zstd", "file", "stream")
SPEEDS = (5, 10)
COUNT = len(list(itertools.permutations(METHODS)))


def require(ok, message):
    if not ok:
        raise ValueError(message)


def sha256(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def checked_csv(cfg, name):
    path = HERE / (name + ".csv")
    require(sha256(path) == cfg[name + "_sha256"], f"Input digest differs for {name}")
    with path.open(encoding="utf-8", newline="") as f:
        return list(csv.DictReader(f))


def modes(variant):
    return MODES if variant == "original" else MODES[1:]


def check_timing_sdk(cfg):
    """Verify the exact artifacts used for timing, even from a newer preview checkout."""
    version = cfg["sdk_version"]
    require(re.fullmatch(r"[0-9]+[.][0-9]+[.][0-9]+", version), "Invalid timing SDK tag")
    demo = "android/demo/"
    current = (ROOT / demo / "libs/storepack.version").read_text().strip() == version

    def read(path):
        if current:
            return (ROOT / path).read_bytes()
        # The version and its hashes are pinned in run.json. No network access.
        spec = f"refs/tags/v{version}:{path}"
        try:
            return subprocess.check_output(["git", "show", spec], cwd=ROOT, stderr=subprocess.PIPE)
        except subprocess.CalledProcessError as exc:
            raise ValueError(f"Missing measured SDK. Fetch v{version} with git fetch origin tag v{version}") from exc

    require(read(demo + "libs/storepack.version").decode().strip() == version, "Demo SDK version")
    require(f'\nversion = "{version}"\n' in read("Cargo.toml").decode(), "Crate version")
    aar = read(demo + f"libs/storepack-android-{version}.aar")
    require(hashlib.sha256(aar).hexdigest() == cfg["storepack_aar_sha256"], "Timing AAR")
    with zipfile.ZipFile(io.BytesIO(aar)) as package:
        lib = "libstorepack_jni.so"
        payload = package.read(f"jni/{cfg['abi']}/{lib}")
        require(hashlib.sha256(payload).hexdigest() == cfg["device_files_sha256"][lib],
                "Device library differs from the AAR")
    java = read(demo + "src/main/java/io/github/zzjzzj1/storepack/demo/Benchmark.java")
    require(hashlib.sha256(java).hexdigest() == cfg["benchmark_java_sha256"], "Timed benchmark source")


def load_o4(cases):
    cfg = json.loads((HERE / "o4.json").read_text(encoding="utf-8"))
    version = cfg["version"]
    libs = ROOT / "android/demo/libs"
    require((libs / "storepack.version").read_text().strip() == version, "Preview SDK version")
    require(f'\nversion = "{version}"\n' in (ROOT / "Cargo.toml").read_text(), "Preview crate")
    aar = libs / f"storepack-android-{version}.aar"
    require(sha256(aar) == cfg["aar_sha256"], "Preview AAR")
    with zipfile.ZipFile(aar) as package:
        with zipfile.ZipFile(io.BytesIO(package.read("classes.jar"))) as classes:
            prefix = "io/github/zzjzzj1/storepack/"
            sdk = classes.read(prefix + "StorePack.class")
            require(prefix + "O4Session.class" in classes.namelist() and
                    b"restoreToFile" in sdk and b"openFileRestore" in sdk, "O4 API missing")
        for abi in ("arm64-v8a", "armeabi-v7a"):
            require(package.getinfo(f"jni/{abi}/libstorepack_jni.so").file_size > 0, abi)
    require(cfg["pack"] == {"quality": 11, "group_mib": 56, "reorder": "auto", "threads": 5},
            "O4 packing options")
    seen = set()
    for row in checked_csv(cfg, "o4"):
        key = int(row["id"]), row["variant"]
        require(key in cases and key not in seen, f"Unexpected O4 row {key}")
        seen.add(key)
        case = cases[key]
        require(all(case[k] == row[k] for k in ("package", "apk_sha256")), f"O4 input {key}")
        require(row["o4_exact"] == "1" and re.fullmatch("[a-f0-9]{64}", row["o4_sha256"]),
                f"Unverified O4 output {key}")
        size, groups, records, index = (int(row[k]) for k in
                                       ("o4_bytes", "groups", "records", "index_bytes"))
        require(1 <= groups <= 4096 and groups <= records <= 32768 and
                21 < index < size and row["reordered"] in ("0", "1"), f"O4 layout {key}")
        case.update(o4_bytes=size, reordered=int(row["reordered"]))
    require(len(seen) == len(cases) == 2 * cfg["size_apps"], "Incomplete O4 cases")
    return cfg


def load():
    cfg = json.loads((HERE / "run.json").read_text(encoding="utf-8"))
    check_timing_sdk(cfg)
    require(sha256(HERE / "BenchDriver.java") == cfg["driver_java_sha256"], "Driver source")
    require(sha256(HERE / "round.sh") == cfg["device_files_sha256"]["round.sh"], "Round driver")
    require(cfg["threads"] == 4 and cfg["auto_budget_mib"] == BUDGET, "Worker configuration")
    require(cfg["cache"] == "warm" and cfg["rounds"] == COUNT, "Expected six warm reads")
    require(cfg["zstd_level"] == 19 and cfg["pack"] == {
        "o1": {"level": 19}, "o2": {"level": 19}, "o3": {"level": 22, "frame_mib": 128}
    }, "Compression settings")
    require(set(cfg["devices"]) == {"redmi", "vivo", "oneplus"}, "Device set")
    cases = {}
    for row in checked_csv(cfg, "cases"):
        key = int(row["id"]), row["variant"]
        require(key not in cases and key[1] in VARIANTS, f"Unexpected case {key}")
        for method in ("apk", "zstd", *MODES):
            size = method + "_bytes"
            row[size] = int(row[size])
            require(row[size] > 0, f"Empty input {key}")
            require(re.fullmatch("[0-9a-f]{64}", row[method + "_sha256"]), f"Digest {key}")
            if method != "apk":
                require(row[method + "_exact"] == "1", f"Unverified {method} in {key}")
        cases[key] = row
    ids = sorted({i for i, _ in cases})
    require(len(ids) == cfg["size_apps"] and len(cases) == len(ids) * 2, "Incomplete pairs")
    require(len({cases[i, "original"]["package"] for i in ids}) == len(ids), "Duplicate package")
    for i in ids:
        for col in ("name", "package", "version", "version_code"):
            require(cases[i, "original"][col] == cases[i, "stored"][col], f"Unpaired app {i}")
    cfg["o4"] = load_o4(cases)
    timed = cfg["timing_apps"]
    require(len(timed) == len(set(timed)) > 0 and set(timed) <= set(ids), "Timing samples")
    trials = checked_csv(cfg, "trials")
    order = defaultdict(dict)
    values = defaultdict(list)
    intervals = defaultdict(list)
    for row in trials:
        dev, i, v, mode = row["device"], int(row["id"]), row["variant"], row["mode"]
        key = dev, i, v, mode
        require(dev in cfg["devices"] and i in timed and v in VARIANTS and mode in modes(v),
                f"Unexpected trial {key}")
        method = row["method"]
        rnd, pos = int(row["round"]), int(row["order"])
        require(method in METHODS and 1 <= rnd <= COUNT and 1 <= pos <= 3, f"Order {key}")
        group = order[key, rnd]
        require(pos not in group, f"Duplicate position {key}")
        group[pos] = method
        ref = cases[i, v]
        z = method == "zstd"
        size = ref[("zstd" if z else mode) + "_bytes"]
        require(row["name"] == ref["name"] and row["verified"] == "1", f"Byte check {key}")
        require(int(row["input_bytes"]) == size and int(row["output_bytes"]) == ref["apk_bytes"],
                f"Size mismatch {key}")
        require(int(row["threads"]) == (1 if z else cfg["threads"]) and
                row["auto_budget_mib"] == ("-" if z else str(BUDGET[mode])), f"Budget {key}")
        pages = (size + cfg["page_bytes"] - 1) // cfg["page_bytes"]
        require(row["cache"] == "warm" and int(row["resident_pages"]) == int(row["pages"]) == pages,
                f"Unverified page residency {key}")
        for edge in ("start", "end"):
            require(int(row[f"thermal_{edge}"]) == 0 and
                    0 < int(row[f"battery_{edge}_deci_c"]) < 420 and
                    int(row[f"mask_{edge}"]) & 0xf0, f"Device state {key}")
        t0, t1 = int(row["boot_start_ns"]), int(row["boot_end_ns"])
        wall, cpu = int(row["restore_ns"]), int(row["process_cpu_ns"])
        require(0 <= t0 < t1 and 0 < wall <= t1 - t0 and 0 < cpu <= 8 * (t1 - t0), f"Timer {key}")
        intervals[dev].append((t0, t1))
        values[key, method].append((wall, cpu))
    median = {}
    permutations = set(itertools.permutations(METHODS))
    for dev in cfg["devices"]:
        spans = sorted(intervals[dev])
        require(all(a[1] <= b[0] for a, b in zip(spans, spans[1:])), f"Overlapping runs on {dev}")
        for i, v in itertools.product(timed, VARIANTS):
            for mode in modes(v):
                key = dev, i, v, mode
                sequences = {tuple(order[key, rnd].get(pos) for pos in (1, 2, 3))
                             for rnd in range(1, COUNT + 1)}
                require(sequences == permutations, f"Missing trial or permutation {key}")
                median[key] = [statistics.median(p[field] for p in values[key, method]) / 1e6
                               for field in (0, 1) for method in METHODS]
    require(len(trials) == len(median) * COUNT * 3, "Trial count")
    return cfg, cases, median, len(trials)


def table(header, data):
    lines = [header, ["---"] + ["---:"] * (len(header) - 1), *data]
    return "\n".join("| " + " | ".join(map(str, row)) + " |" for row in lines)


def as_csv(header, data):
    text = io.StringIO()
    out = csv.writer(text, lineterminator="\n")
    out.writerow(header)
    out.writerows(data)
    return text.getvalue()


def saving(size, baseline):
    return 100 * (1 - size / baseline)


def totals(cases, ids, v):
    return {method: sum(cases[i, v][method + "_bytes"] for i in ids)
            for method in ("apk", "zstd", *SIZE_MODES)}


def size_table(cases, ids):
    totals_by_input = [totals(cases, ids, v) for v in VARIANTS]
    rows = []
    for method in ("apk", "zstd", *SIZE_MODES):
        label = {"apk": "原始 APK", "zstd": "直接 Zstd 19"}.get(method, method.upper())
        row = [label]
        for info in totals_by_input:
            row += [f"{info[method] / MIB / 1024:.2f} GiB",
                    f"{saving(info[method], info['zstd']):.2f}%" if method in SIZE_MODES else "—"]
        rows.append(row)
    return table(["分发方式", "原签名包", "较 Zstd 19 节省", "免压缩模拟包", "较 Zstd 19 节省"], rows)


def sizes_page(cases, ids):
    text = ["# 各应用下载大小", "", f"共 {len(ids)} 款应用，每款使用两份输入。所有分发包均已还原并与对应输入逐字节比对。"
            "下表单位为 MiB，括号内是与同一 APK 直接使用 Zstd 19 相比的节省率。负值表示下载量增加。", "",
            "[测试方法](README.md) · [原包、Zstd 及 O1～O3](cases.csv) · [O4 字节数、分组和校验值](o4.csv)", "", size_table(cases, ids), ""]
    for v, title in VARIANTS.items():
        rows = []
        for i in ids:
            r = cases[i, v]
            z = r["zstd_bytes"]
            row = [r["name"], r["version"], f"{r['apk_bytes'] / MIB:.2f}", f"{z / MIB:.2f}"]
            for m in SIZE_MODES:
                n = r[m + "_bytes"]
                row.append(f"{n / MIB:.2f}（{saving(n, z):.2f}%）")
            rows.append(row)
        wins = [sum(cases[i, v][m + "_bytes"] < cases[i, v]["zstd_bytes"] for i in ids)
                for m in SIZE_MODES]
        smaller = sum(cases[i, v]["o4_bytes"] < cases[i, v]["o3_bytes"] for i in ids)
        text.extend([f"## {title}", "",
                     f"O1、O2、O3、O4 分别有 {wins[0]}、{wins[1]}、{wins[2]}、{wins[3]} 款"
                     f"低于直接 Zstd 19。O4 有 {smaller} 款低于 O3。", "",
                     table(["应用", "版本", "APK", "Zstd 19", *[m.upper() for m in SIZE_MODES]], rows), ""])
    return "\n".join(text)


def o4_summary(cases, ids):
    rows = []
    for v, name in VARIANTS.items():
        t = totals(cases, ids, v)
        wins = sum(cases[i, v]["o4_bytes"] < cases[i, v]["o3_bytes"] for i in ids)
        reordered = sum(cases[i, v]["reordered"] for i in ids)
        rows.append([name, *[f"{t[m] / (1 << 30):.2f}" for m in ("zstd", "o3", "o4")],
                     f"{saving(t['o4'], t['zstd']):.2f}%", f"{saving(t['o4'], t['o3']):.2f}%",
                     f"{wins}/{len(ids)}", f"{reordered}/{len(ids)}"])
    return "\n".join([
        f"## {len(ids)} 款应用的包体评测", "",
        "总量单位为 GiB，计算时使用完整 APKR 的字节数，包含目录和校验字段。"
        "每份归档都已还原，并与对应输入逐字节比较。", "",
        table(["输入", "直接 Zstd 19", "O3", "O4", "较 Zstd 节省", "较 O3 节省", "小于 O3", "使用重排"], rows), "",
        "同一组输入内按总字节数计算降幅。免压缩模拟包将 DEX 和 SO 改为 ZIP STORED，未重新签名。"
        "O4 相对 O3 的差异包括外层算法、分组方式和记录顺序，无法从这组数据单独估计重排的贡献。", "",
        "[逐应用对照](../benchmarks/android/sizes.md) · [O4 原始字节数](../benchmarks/android/o4.csv) · "
        "[参数与样本说明](../benchmarks/android/README.md#下载大小)",
    ])


def aggregate(cfg, cases, median):
    ids = cfg["timing_apps"]
    normalized = {}
    for dev, v in itertools.product(cfg["devices"], VARIANTS):
        raw_bytes = totals(cases, ids, v)["apk"]
        for m in modes(v):
            values = [median[dev, i, v, m] for i in ids]
            normalized[dev, v, m] = [sum(group) * 100 * MIB / raw_bytes for group in zip(*values)]
    return normalized


def metric_csv(cfg, cases, median, normalized):
    labels = ["zstd_ms", "file_ms", "stream_ms", "zstd_cpu_ms", "file_cpu_ms", "stream_cpu_ms"]
    rows = []
    for (dev, i, variant, mode), times in median.items():
        row = cases[i, variant]
        sizes = [row[k + "_bytes"] for k in ("apk", "zstd", mode)]
        rows.append([dev, i, row["name"], variant, mode, *sizes,
                     *(f"{x:.7f}" for x in times)])
    summary = []
    for (dev, v, m), times in normalized.items():
        s = totals(cases, cfg["timing_apps"], v)
        summary.append([dev, v, m, len(cfg["timing_apps"]), s["apk"], s["zstd"], s[m],
                        *(f"{x:.7f}" for x in times)])
    sizes = ["apk_bytes", "zstd_bytes", "apkr_bytes"]
    return {
        "results.csv": as_csv(["device", "id", "name", "variant", "mode", *sizes, *labels], rows),
        "per-100mib.csv": as_csv(["device", "variant", "mode", "apps", *sizes, *labels], summary),
    }


def device_page(dev, name, cfg, cases, median):
    text = [f"# {name} · 整包还原", "",
            "[测试口径](README.md) · [各应用下载大小](sizes.md) · [实测数据](trials.csv)", "",
            "每项还原耗时为同一输入热读 6 次的中位数，单位为毫秒。每档都有单独交错测量的 Zstd JNI 对照。"
            "差值按对应接口减去 Zstd JNI 计算，负数表示耗时缩短。", ""]
    for v, title in VARIANTS.items():
        for m in modes(v):
            rows = []
            for i in cfg["timing_apps"]:
                z, f, s = median[dev, i, v, m][:3]
                rows.append([cases[i, v]["name"], f"{z:.1f}", f"{f:.1f}", f"{f-z:+.1f}",
                             f"{s:.1f}", f"{s-z:+.1f}"])
            text.extend([f"## {title} · {m.upper()}", "",
                         table(["应用", "Zstd JNI", "文件", "文件差值", "流式", "流式差值"], rows), ""])
    return "\n".join(text)


def timing_table(cfg, normalized, variant):
    rows = []
    for m in modes(variant):
        for d, device in cfg["devices"].items():
            z, f, s = normalized[d, variant, m][:3]
            rows.append([m.upper(), device["name"], f"{z:.1f}", f"{f:.1f}", f"{f-z:+.1f}",
                         f"{s:.1f}", f"{s-z:+.1f}"])
    return table(["档位", "设备", "Zstd JNI", "文件还原", "文件差值", "流式还原", "流式差值"], rows)


def headline(cfg, cases, ids, normalized):
    orig, stored = [totals(cases, ids, v) for v in VARIANTS]
    a, b, c, d = [saving(orig[m], orig["zstd"]) for m in SIZE_MODES]
    zstd_saving = saving(stored["o3"], stored["zstd"])
    o2_saving = saving(stored["o3"], stored["o2"])
    rows = [normalized[dev, "stored", "o3"] for dev in cfg["devices"]]
    gains = [z - f for z, f, *_ in rows]
    timing = (f"按每 100 MiB 输入折算，4 线程 O3 文件还原比单线程 Zstd JNI "
              f"少用 **{min(gains):.1f}～{max(gains):.1f} ms**。"
              if min(gains) > 0 else "文件还原与顺序流式还原的表现见分机型数据。")
    return "\n".join([
        "StorePack APK 是面向 Android 应用商店全量分发的无损压缩库。服务端把已签名 APK 打包为 `.apkr`，"
        "客户端可**边下载边还原**，输出与原签名 APK 逐字节一致。O1～O3 可以直接写入 Android 安装会话，"
        "O4 通过并发下载和定位写入生成本地 APK。", "",
        f"在抖音、微信、美团等 **{len(ids)} 款主流应用**上，相比直接 Zstd 19，原签名包的总下载量"
        f"分别减少 **{a:.2f}%（O1）**、**{b:.2f}%（O2）**、**{c:.2f}%（O3）** 和 **{d:.2f}%（O4）**。", "",
        "> **[O4 预览](docs/o4.md)** 优先减小下载包。服务端把相似记录排在一起，按组使用 Brotli 压缩。"
        f"在原签名包上比 O3 再少 **{saving(orig['o4'], orig['o3']):.2f}%**。"
        f"在 {len(ids)} 款 DEX 和 SO 免压缩模拟包上，O4 比直接 Zstd 19 少传 **{saving(stored['o4'], stored['zstd']):.2f}%**，"
        f"比 O3 再少 **{saving(stored['o4'], stored['o3']):.2f}%**。"
        "支持单路响应和多路分组下载，输出需要可定位文件。"
        "[试用方法](#选择-o4) · [逐应用包体](benchmarks/android/sizes.md)", "",
        f"> **需要直接写入安装会话，且 DEX 和 SO 均免压缩时，推荐 O3。** 在 {len(ids)} 款免压缩模拟包上，"
        f"O3 的总下载量比直接 Zstd 19 少 **{zstd_saving:.2f}%**，比 O2 少 **{o2_saving:.2f}%**。", ">",
        f"> 其中 {len(cfg['timing_apps'])} 款在 {len(rows)} 台手机上做了热读测试。"
        f"{timing}[查看文件和流式还原耗时](benchmarks/android/)"
    ])


def benefits(cfg, cases, ids, normalized):
    s = totals(cases, ids, "original")
    unit = 100 / s["apk"]
    installs = 165_200_000 * 30
    data = []
    for m in SIZE_MODES:
        saved = unit * (s["zstd"] - s[m])
        annual = saved * installs
        traffic = annual / 1024 * 0.11
        peak = annual * MIB * 8 / (365 * 86400 * 1e6) * 2 * 0.48 * 365
        data.append([m.upper(), f"{s[m]*unit:.2f} MiB", f"{saved:.2f} MiB",
                     f"{annual / (1 << 30):.2f} PiB", f"**{traffic/1e4:,.0f} 万元**",
                     f"**{peak/1e4:,.0f} 万元**"])
    text = [
        f"按 {len(ids)} 款原签名包的总字节数折算，每分发 100 MiB APK，直接使用 Zstd 19 "
        f"需传输 {s['zstd']*unit:.2f} MiB。下表估算在这个基础上使用 StorePack 能节省的 CDN 费用。", "",
        "[小米 2025 年报](https://ir.mi.com/system/files-encrypted/nasdaq_kms/assets/2026/04/28/"
        "5-29-08/Xiaomi%202025%20AR_EN.pdf#page=14)披露其全球智能手机出货量为 1.652 亿台。"
        "以这一规模为例，假设每台新机下载 30 款应用，平均原包为 100 MiB，全年共 49.56 亿次全量下载。"
        "估算只计新增设备，未计存量设备的下载。", "",
        table(["模式", "每次下载", "每次少传", "每年少传", "按流量年省", "按峰值带宽年省"], data), "",
        "假设流量单价为 0.11 元/GiB，或按峰值带宽计费，每天每 Mbps 为 0.48 元，"
        "峰值降幅为平均带宽降幅的 2 倍。两种估算不能相加，实际费用取决于商店覆盖率、应用构成和计费合同。", "",
        "### 下载与还原用时", "",
        f"下表使用同一批 {len(cfg['timing_apps'])} 款真机样本的原签名包大小和热读耗时，"
        "折算为每 100 MiB APK。假设先下载到本地再还原，耗时等于下载量除以网速加上还原时间。"
        "括号内为相对同组 Zstd JNI 的缩短比例，负数表示总用时增加。", "",
    ]
    # Size and time must refer to the same APK population.
    sub = totals(cases, cfg["timing_apps"], "original")
    for index, title in ((1, "文件还原"), (2, "流式还原")):
        if index == 2:
            text.extend(["<details>", "<summary>先下载到本地再用流式接口还原的估算</summary>", ""])
        rows = []
        for m in MODES:
            for dev, device in cfg["devices"].items():
                times = normalized[dev, "original", m]
                row = [m.upper(), device["name"]]
                for speed in SPEEDS:
                    baseline = sub["zstd"] * 100 / sub["apk"] / speed + times[0] / 1000
                    now = sub[m] * 100 / sub["apk"] / speed + times[index] / 1000
                    row.extend([f"{baseline:.2f} s", f"{now:.2f} s（{saving(now, baseline):.2f}%）"])
                rows.append(row)
        cols = ["档位", "设备", "5 MiB/s · Zstd", f"下载 + {title}",
                "10 MiB/s · Zstd", f"下载 + {title}"]
        text.extend([table(cols, rows), ""])
        if index == 2:
            text.extend(["</details>", ""])
    text.append("表中不含网络波动、系统安装和首次启动。使用 O2、O3 分发需要重建 DEFLATE 的条目时，"
                "推荐[分片下载，边下载边还原](#3-分段还原)。实际重叠时间取决于下载和写入速度。")
    return "\n".join(text)

def links(cfg, prefix=""):
    return " · ".join(f"[{info['name']}]({prefix}{key}.md)"
                      for key, info in cfg["devices"].items())
def timing_notes(cfg, normalized):
    n = len(cfg["timing_apps"])
    return [
        f"{n} 款应用在每台设备上各测 6 轮。每轮交错执行 Zstd JNI、文件还原和流式还原。"
        "先取各应用的中位耗时，再按累计 APK 字节数折算为**每 100 MiB 的毫秒数**。"
        "各档的 Zstd JNI 数据来自各自的同组对照，差值为 StorePack 减去 Zstd JNI。", "",
        "#### 原签名包", "", timing_table(cfg, normalized, "original"), "",
        "#### DEX/SO 免压缩模拟包", "",
        "需要顺序输出且 DEX 和 SO 均免压缩时，优先推荐 O3。O2 和 O3 都省去了重建这些条目 DEFLATE 流的工作，"
        "O3 还可以跨条目压缩重复内容。仅 DEX 免压缩、SO 仍用 DEFLATE 时，建议用实际签名包单独测试。", "",
        timing_table(cfg, normalized, "stored"),
    ]


def benchmark(cfg, cases, ids, normalized):
    return "\n".join([
        f"### {len(ids)} 款应用的总下载量", "",
        "同一款应用分别使用原签名包和 DEX/SO 免压缩模拟包。"
        "每一列均以同一批输入直接使用 Zstd 19 压缩后的总字节数为基线。"
        "模拟包只用于测试，未重新签名。", "", size_table(cases, ids), "",
        "[逐应用包体](benchmarks/android/sizes.md) · [原包、Zstd 及 O1～O3 字节数](benchmarks/android/cases.csv) · "
        "[O4 字节数及校验值](benchmarks/android/o4.csv)", "",
        "### Android SDK 热读还原耗时", "",
        f"本表为 SDK {cfg['sdk_version']} 的 O1～O3 热读数据。O4 仅列包体结果，真机耗时待补充。", "",
        *timing_notes(cfg, normalized), "",
        "使用 4 线程 StorePack 和单线程 Zstd JNI，热读前确认输入页已全部驻留。"
        "计时包括解码和输出文件写入，不含强制刷盘、网络传输或系统安装。每次还原均与输入 APK 逐字节比对。", "",
        "O1、O2、O3、O4 的默认[分包预算](#分包预算)分别为 40、100、133、178 MiB。"
        "预算约束在途缓冲区，进程内存还包括线程栈、解码器和运行时开销。", "",
        links(cfg, "benchmarks/android/") + " · [测试方法与原始记录](benchmarks/android/)",
    ])


def method_page(cfg, cases, ids, normalized, count):
    n = len(cfg["timing_apps"])
    names = "、".join(cases[i, "original"]["name"] for i in cfg["timing_apps"])
    rows = [[d["name"], d["model"], d["soc"], d["android"]] for d in cfg["devices"].values()]
    return "\n".join([
        "# Android SDK 真机基准", "",
        f"**{len(ids)} 款应用**各使用两份输入，比较直接 Zstd 19 与 O1～O4 的下载量。"
        f"其中 **{n} 款**在三台 Android 手机上测量 O1～O3 的整包还原耗时。"
        f"SDK {cfg['sdk_version']} 共 {count:,} 次有效还原，每次输出均与输入逐字节一致。"
        "O4 暂无真机耗时数据。", "",
        "[逐应用包体](sizes.md) · " + links(cfg) + " · [测试配置](run.json)", "",
        "## 下载大小", "", size_table(cases, ids), "",
        "每款应用选用同一版本的一个 base APK，不包含额外的 split APK、网络协议开销、"
        "分片清单或应用内下载的资源。节省率为 1 减去分发总字节数与直接 Zstd 总字节数之比。", "",
        "- **原签名包**保留原始 ZIP 布局、条目压缩方式和 APK 签名。",
        "- **免压缩模拟包**由 [store_code.py](store_code.py) 展开采用 DEFLATE 的 DEX 和 SO，"
        "改为 ZIP STORED，保留其他条目的负载和顺序，更新 ZIP 头与目录偏移。模拟包未重新签名或对齐，"
        "只用于测量包体和还原性能，不能直接安装。", "",
        f"基线直接用 Zstd {cfg['zstd']} 级别 19 压缩整个 APK。O1 和 O2 使用级别 19，"
        "O3 使用级别 22，按约 128 MiB 的 APK 输出划分外层帧。"
        "记录 APKR 整包字节数，包含还原所需的元数据。", "",
        f"[O4](../../docs/o4.md) 使用 Brotli {cfg['o4']['brotli']} 质量 11，分组目标为 56 MiB 的变换后记录。"
        "服务端比较原序和重排两种布局的整包长度，保留更小的一份。按输入 APK 的 SHA-256 与对照组配对。"
        "两个输入组均逐字节还原验证。", "",
        "## 真机热读", "", table(["设备", "型号", "处理器", "Android"], rows), "",
        f"计时样本为{names}。", "",
        *timing_notes(cfg, normalized), "",
        "## 测试方法", "",
        f"手机运行 [SDK {cfg['sdk_version']} Demo 的还原代码]({REPO}/blob/v{cfg['sdk_version']}/"
        "android/demo/src/main/java/io/github/zzjzzj1/storepack/demo/Benchmark.java)。"
        "[测试入口](BenchDriver.java) 通过 `app_process64` 为每次测量启动独立的 ART 进程。"
        f"实测架构为 `{cfg['abi']}`，StorePack 使用该版本 Demo 随附的 AAR，"
        f"基线使用 [zstd-jni](https://github.com/luben/zstd-jni) {cfg['zstd_jni']}。", "",
        "| 还原路径 | 接口与参数 |", "| --- | --- |",
        "| Zstd JNI | 单线程 `ZstdInputStreamNoFinalizer`，128 KiB 读写缓冲，写到文件 |",
        "| StorePack 文件 | `restoreFile(source, target)`，4 线程，自动预算 |",
        "| StorePack 流式 | `restore(input, output)`，4 线程，文件输入流与文件输出流 |", "",
        "1. 将输入放在设备本地。计时前读入所有输入页，使用 `mincore` 确认全部驻留。"
        "热读只指输入缓存，不额外执行一次还原来预热解码器。",
        "2. 对同一设备、应用、输入和档位，6 轮覆盖三条路径的全部 6 种排列。"
        "每轮都测独立的 Zstd JNI 对照。检查温控状态、电池温度、在线 CPU 和可用核心。",
        "3. 用 `System.nanoTime()` 测量一次还原调用，包含该路径内的文件打开、解码、输出写入和关闭。"
        "不计进程启动、输入导入、页缓存准备、结果校验、强制刷盘或系统安装。",
        "4. 在设备上比较输出长度和每个字节。记录每次耗时与进程 CPU 时间。"
        "CPU 时间按进程累计所有线程，其采样区间还覆盖紧邻调用的文件检查。", "",
        "```text",
        "每 100 MiB 还原耗时 = 100 × 各应用耗时中位数之和 / 各输入 APK 的 MiB 数之和",
        "文件差值 = 文件还原耗时 − 同组 Zstd JNI 耗时",
        "流式差值 = 流式还原耗时 − 同组 Zstd JNI 耗时",
        "```", "",
        "## 数据和验证", "",
        "| 文件 | 内容 |", "| --- | --- |",
        "| [cases.csv](cases.csv) | 应用版本、两种输入和四种分发方式的字节数、摘要及校验状态 |",
        "| [o4.csv](o4.csv) · [o4.json](o4.json) | O4 包体、布局、逐字节校验状态、构建参数与预览 AAR 摘要 |",
        "| [trials.csv](trials.csv) | 每次实测的顺序、耗时和进程 CPU 时间（纳秒）、页驻留、温控与比对结果 |",
        "| [results.csv](results.csv) | 每款应用 6 次热读的中位耗时和进程 CPU 时间（毫秒） |",
        "| [per-100mib.csv](per-100mib.csv) | 每 100 MiB 的耗时、进程 CPU 时间及对应样本总字节数 |",
        "| [run.json](run.json) | 硬件、SDK、测试工具、输入清单和原始记录的摘要 |", "",
        "在仓库根目录执行以下命令可复算表格，并检查配对样本、6 种顺序、页驻留、"
        "输入输出长度、SDK 摘要和计时区间。复算无需手机或 APK。请保留实测 SDK 的 Git 标签。浅克隆可先执行 `git fetch origin tag v0.10.0`。", "",
        "```sh", "python3 benchmarks/android/report.py --check", "```", "",
        "若已持有对应版本的 APK，可按 `<目录>/<包名>/base.apk` 放置输入。"
        "以下命令从原签名包生成 O4 并核对记录的字节数与 SHA-256，然后分别从文件和管道还原。", "",
        "```sh", "cargo build --release --locked --bin storepack-apk",
        "python3 benchmarks/android/verify_apps.py ./samples --variant original --mode o4 --repack",
        "```", "",
        "对照设备端执行顺序可查看 [run-app.sh](run-app.sh) 和 [round.sh](round.sh)。"
        "输入准备、读页采样和逐字节比对见 [sync_inputs.c](sync_inputs.c)、"
        "[trialclock.c](trialclock.c) 和 [compare.c](compare.c)。", "",
    ])


def release_notes(cfg, cases, ids):
    preview = cfg["o4"]
    if "-" in preview["version"]:
        v = preview["version"]
        return "\n".join([
            f"# StorePack APK {v}", "",
            "O4 预览支持完整文件还原、单路响应流和多组并发下载。"
            "还原需要可定位的本地文件。需要顺序输出到安装会话时，请选择 O1～O3。", "",
            size_table(cases, ids), "",
            "按两组各 100 款应用的总字节数计算。免压缩组仅用于模拟测试。"
            "[包体与校验](../benchmarks/android/sizes.md) · [算法原理](o4.md)", "",
            "## 试用", "",
            f"使用预览分支的 [Android AAR](../android/demo/libs/storepack-android-{v}.aar) "
            "和 [Demo](../android/demo/)，服务端从同一分支构建。", "",
            f"AAR SHA-256 `{preview['aar_sha256']}`", "",
            "```sh", "cargo build --release --locked --bin storepack-apk",
            "./target/release/storepack-apk pack base.apk demo.apkr -O4",
            "./target/release/storepack-apk restore demo.apkr checked.apk",
            "cmp base.apk checked.apk", "```", "",
            "[Android 接入和断点恢复](../android/README.md#o4-分组下载与恢复) · "
            "[命令行参数](../README.md#快速开始)", "",
        ])
    ver = cfg["sdk_version"]
    ref = f"{REPO}/tree/v{ver}"
    url = f"{REPO}/releases/download/v{ver}"
    cli = f"storepack-apk-v{ver}"
    sdk = f"storepack-android-{ver}.aar"
    original = totals(cases, ids, "original")
    stored = totals(cases, ids, "stored")
    lines = [
        "StorePack APK 面向 Android 应用商店的全量分发。服务端压缩已签名的 APK，"
        "Android 客户端支持文件还原、顺序流式写入和分段还原。", "",
        "## 选择打包模式", "",
        "- **O1** 保留 DEFLATE 的 LZ77 匹配决策，适合保留现有下载链路的商店。",
        f"- **[O2]({ref}/docs/o2.md)** 利用 [DEX 和 ARM64 SO 的文件结构]({ref}/docs/structured-transforms.md) "
        "压缩代码条目。需要更细的分片、较低的分包预算或更短的本地还原时间时，可优先评估 O2。",
        f"- **[O3]({ref}/docs/o3.md)** 适合优先减少下载量的商店。**DEX 和 SO 均以 ZIP STORED 保存时，推荐 O3。** "
        "相邻记录共享 Zstd 窗口，客户端无需重建这些条目的 DEFLATE 流。支持分片的下载器可边下载边还原。", "",
        f"## {len(ids)} 款应用的下载量", "",
        f"与直接 Zstd 19 相比，原签名包总下载量在 O1、O2、O3 下分别减少 "
        f"**{saving(original['o1'], original['zstd']):.2f}%**、"
        f"**{saving(original['o2'], original['zstd']):.2f}%**、"
        f"**{saving(original['o3'], original['zstd']):.2f}%**。"
        f"在 DEX/SO 免压缩模拟包上，O3 比直接 Zstd 19 少传 **{saving(stored['o3'], stored['zstd']):.2f}%**，"
        f"比 O2 少传 **{saving(stored['o3'], stored['o2']):.2f}%**。", "",
        f"[逐应用包体]({ref}/benchmarks/android/sizes.md) · "
        f"[{len(cfg['timing_apps'])} 款应用在三台 Android 真机上的热读耗时]({ref}/benchmarks/android)", "",
        "## 下载", "", "| 平台 | 文件 |", "| --- | --- |",
    ]
    for label, arch in (("Linux x86-64", "linux-x86_64"), ("Linux ARM64", "linux-arm64"),
                        ("macOS Apple 芯片和 Intel", "macos-universal"),
                        ("Android ARM64 命令行", "android-arm64-v8a")):
        name = f"{cli}-{arch}.tar.gz"
        lines.append(f"| {label} | [{name}]({url}/{name}) |")
    lines.extend([
        f"| Android SDK · armeabi-v7a、arm64-v8a | [{sdk}]({url}/{sdk}) |", "",
        f"[全部文件校验值]({url}/SHA256SUMS) · [AAR 校验值]({url}/{sdk}.sha256)", "",
        f"AAR SHA-256 `{cfg['storepack_aar_sha256']}`", "",
        "## 快速验证", "", "```sh",
        "./storepack-apk pack base.apk release-o3.apkr -O3",
        "./storepack-apk restore release-o3.apkr release-checked.apk",
        "cmp base.apk release-checked.apk", "```", "",
        f"[命令行用法]({ref}#快速开始) · [Android SDK 接入]({ref}/android) · "
        f"[边下载边还原和断点续传]({ref}/android#断网后复用本地缓存)", "",
    ])
    return "\n".join(lines)


def replace_section(doc, section, replacement):
    start, end = (f"<!-- android-{section}-{edge} -->" for edge in ("start", "end"))
    require(doc.count(start) == doc.count(end) == 1, f"Missing marker pair for {section}")
    before, _, rest = doc.partition(start)
    require(end in rest, f"Invalid marker order for {section}")
    return before + start + "\n" + replacement.strip() + "\n" + end + rest.partition(end)[2]


def render(cfg, cases, median, count):
    ids = sorted({i for i, _ in cases})
    normalized = aggregate(cfg, cases, median)
    root = ROOT / "README.md"
    text = root.read_text(encoding="utf-8")
    text = replace_section(text, "summary", headline(cfg, cases, ids, normalized))
    text = replace_section(text, "benefits", benefits(cfg, cases, ids, normalized))
    text = replace_section(text, "benchmark", benchmark(cfg, cases, ids, normalized))
    o4 = ROOT / "docs/o4.md"
    output = {
        root: text,
        o4: replace_section(o4.read_text(encoding="utf-8"), "o4", o4_summary(cases, ids)),
        ROOT / "docs/release.md": release_notes(cfg, cases, ids),
        HERE / "README.md": method_page(cfg, cases, ids, normalized, count),
        HERE / "sizes.md": sizes_page(cases, ids),
    }
    for dev, details in cfg["devices"].items():
        output[HERE / (dev + ".md")] = device_page(dev, details["name"], cfg, cases, median)
    for filename, content in metric_csv(cfg, cases, median, normalized).items():
        output[HERE / filename] = content
    return output


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="Report any differences without writing")
    args = parser.parse_args()
    cfg, cases, median, count = load()
    changed = []
    for dest, text in render(cfg, cases, median, count).items():
        payload = (text.rstrip() + "\n").encode("utf-8")
        if not dest.is_file() or payload != dest.read_bytes():
            changed.append(str(dest.relative_to(ROOT)))
            if not args.check:
                dest.write_bytes(payload)
    if args.check and changed:
        sys.exit("Rebuild the benchmark report with report.py to update " + ", ".join(changed))
    print(f"Verified {cfg['size_apps']} app pairs, {len(cfg['timing_apps'])} timed apps, "
          f"{len(cfg['devices'])} devices, {count} warm trials")


if __name__ == "__main__":
    main()
