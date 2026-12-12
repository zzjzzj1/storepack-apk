"""Reproduce the Android benchmark tables from interleaved on-device trials."""
import argparse
import gzip
import itertools
import json
from dataclasses import dataclass
from pathlib import Path
from statistics import median
from typing import Optional

HERE = Path(__file__).resolve().parent
DATA = HERE / 'three-way.json'
MIB = 1 << 20
METHODS = {'zstd': '直接 Zstd 19', 'sp04': 'StorePack 0.4.0', 'sp05': 'StorePack 0.5.0'}
LABELS = {**METHODS, 'preflate': 'preflate-rs + Zstd 19'}
CACHES = {'cold': '冷读', 'warm': '热读'}


def selected_apps(entries):
    return [entry for entry in entries if entry.get('headline', True)]


def validate(apps):
    if not apps or len({a['package'] for a in apps}) != len(apps):
        raise ValueError('Expected distinct signed APKs')
    orders = set(itertools.permutations(METHODS))
    for app in apps:
        rows = app['trials']
        states = app['thermal']
        state_labels = [str(n) for n in range(7)] + ['end']
        if (len(rows) != 42 or [s['when'] for s in states] != state_labels
                or any(s['thermal_status'] for s in states)):
            raise ValueError(f"Incomplete trials or unexpected thermal status: {app['package']}")
        if any(a['boot_end_ns'] > b['boot_start_ns'] for a, b in zip(rows, rows[1:])):
            raise ValueError(f"Decoder processes overlapped or ran out of order: {app['package']}")
        for r in rows:
            wanted = r['total_pages'] if r['cache'] == 'warm' else 0
            if (not r['byte_compared'] or r['resident_pages'] != wanted or not r['total_pages']
                    or r['input_bytes'] != app[r['codec']+'_bytes']
                    or r['output_bytes'] != app['original_bytes']
                    or not 0 < r['first_write_ms'] <= r['restore_ms'] <= r['synced_ms']
                    or r['rss_kib'] <= 0 or (r['round'] and r['peak_cpu_pct_20ms'] <= 0)):
                raise ValueError(f"Invalid trial for {app['package']}: {r}")
        first_caches = []
        observed = {c: [] for c in CACHES}
        for n in range(7):
            triplets = [r for r in rows if r['round'] == n]
            if len(triplets) != 6:
                raise ValueError('Expected two trials of every method per round')
            first_caches.append(triplets[0]['cache'])
            for i in (0, 3):
                group = triplets[i:i+3]
                cache = group[0]['cache']
                sequence = tuple(r['codec'] for r in group)
                if (sequence not in orders or [r['position'] for r in group] != [1, 2, 3]
                        or any(r['cache'] != cache for r in group)
                        or triplets[0]['cache'] == triplets[3]['cache']):
                    raise ValueError(f"Unexpected trial ordering for {app['package']}")
                if n:
                    observed[cache].append(sequence)
        if (any(a == b for a,b in zip(first_caches, first_caches[1:]))
                or any(set(o) != orders for o in observed.values())):
            raise ValueError(f"Unbalanced cache/codec order for {app['package']}")


def formal(app, cache, codec):
    return sorted((r for r in app['trials'] if r['round'] and
                   r['cache'] == cache and r['codec'] == codec), key=lambda r: r['round'])


def time_ms(app, cache, codec):
    return median(r['restore_ms'] for r in formal(app, cache, codec))


def paired(app, cache, codec, baseline, *, relative=False):
    """Median of within-round differences in milliseconds or fractions of baseline time."""
    deltas = []
    for a, b in zip(formal(app, cache, codec), formal(app, cache, baseline)):
        delta = a['restore_ms'] - b['restore_ms']
        deltas.append(delta / b['restore_ms'] if relative else delta)
    return median(deltas)


def paired_overhead_ms(apps, cache):
    return median(paired(app, cache, 'sp05', 'zstd') for app in apps)


def cold_seconds_per_100_mib(apps, codec):
    original_mib = sum(app['original_bytes'] for app in apps) / MIB
    seconds = sum(time_ms(app, 'cold', codec) for app in apps) / 1000
    return seconds * 100 / original_mib


def cold_overhead_per_100_mib(apps):
    return cold_seconds_per_100_mib(apps, 'sp05') - cold_seconds_per_100_mib(apps, 'zstd')


def sizes(apps):
    return [sum(a[k] for a in apps) for k in ('original_bytes', 'zstd_bytes', 'sp04_bytes', 'sp05_bytes')]


def load_preflate(path, baseline):
    data = json.loads(path.read_text())
    if (data['device'] != baseline['device'] or data['level'] != baseline['level']
            or data['zstd_version'] != baseline['zstd_version'] or data['cold_trials'] != 1):
        raise ValueError('preflate-rs benchmark conditions differ')
    rows = {r['package']: r for r in data['applications']}
    if len(rows) != len(data['applications']) or set(rows) != {a['package'] for a in baseline['applications']}:
        raise ValueError('preflate-rs benchmark cohort differs')
    for app in baseline['applications']:
        r = rows[app['package']]
        if (r['version'] != app['version'] or r['source_sha256'] != app['input_sha256']['source']
                or r['original_bytes'] != app['original_bytes']):
            raise ValueError(f"preflate-rs reference APK differs for {app['name']}")
        if r['status'] == 'verified':
            if (r['byte_compared'] is not True or r['resident_pages'] != 0 or r['total_pages'] <= 0
                    or r['output_bytes'] != app['original_bytes'] or r['wire_bytes'] <= 0
                    or not 0 < r['restore_ms'] <= r['synced_ms'] or r['rss_kib'] <= 0):
                raise ValueError(f"Invalid preflate-rs trial for {app['name']}")
        elif r['status'] not in ('encode_failed', 'restore_failed') or r.get('restore_ms') is not None:
            raise ValueError(f"Invalid preflate-rs failure record for {app['name']}")
    return rows


@dataclass
class Measurement:
    wire_bytes: Optional[int]
    cold: list
    warm: list
    status: str = 'verified'


def collect_measurements(apps, preflate):
    by_app = {}
    for app in apps:
        package = app['package']
        results = {codec: Measurement(app[codec + '_bytes'], formal(app, 'cold', codec),
                                      formal(app, 'warm', codec)) for codec in METHODS}
        if preflate and package in preflate:
            row = preflate[package]
            cold = [row] if row['status'] == 'verified' else []
            results['preflate'] = Measurement(row.get('wire_bytes'), cold, [], row['status'])
        by_app[package] = results
    return by_app


def metric(trials, key, aggregate=median):
    values = [r[key] for r in trials if r.get(key) is not None]
    return aggregate(values) if values else None


def cell(value, pattern, best=None, divisor=1):
    if value is None:
        return '—'
    text = pattern.format(value / divisor)
    return f'**{text}**' if value == best else text


def table_row(*cells):
    return '| ' + ' | '.join(cells) + ' |'


def app_anchor(app):
    # GitHub lowercases custom anchor names, including mixed-case Android package IDs.
    return app['package'].lower().replace('.', '-')


def intro(apps, *, top_suite=False):
    orig, direct, _, wire = sizes(apps)
    sample = (f'选取抖音、微信、支付宝、淘宝等 **{len(apps)} 款 TOP 主流 Android 应用**进行实测。'
              if top_suite else f'在 {len(apps)} 款 Android 应用上实测。')
    return ('StorePack APK 是面向 Android 应用商店全量分发的无损压缩库。服务端利用 APK 内已有的 DEFLATE 结构压缩下载包，'
            '客户端还原的文件与原始签名 APK 逐字节一致。\n\n'
            '**边下载边还原。** 客户端的流式还原接口直接读取下载流，多个工作线程并行还原已收到的独立分包。'
            '接口按原 APK 的字节顺序将结果流式写入目标文件或 Android 安装会话。\n\n'
            f'{sample}StorePack 0.5.0 的下载总量比原包小 '
            f'**{(1-wire/orig):.2%}**，比直接 Zstd 再小 **{(1-wire/direct):.2%}**。'
            f'按每 100 MiB 原始 APK 折算，真机冷读流式还原比直接 Zstd 多用 '
            f'**{cold_overhead_per_100_mib(apps):.3f} 秒**。')


def benefits(count, orig, direct, wire, direct_s, wire_s):
    direct100, wire100 = 100*direct/orig, 100*wire/orig
    shipments = 165_200_000
    installs = 30
    downloads = shipments * installs
    lines = [
        '[小米 2025 年报](https://ir.mi.com/system/files-encrypted/nasdaq_kms/assets/2026/04/28/5-29-08/Xiaomi%202025%20AR_EN.pdf#page=14)'
        f'披露全球智能手机出货量为 **{shipments/1e8:.3f} 亿台**。假设每台新机首次安装 {installs} 款应用，'
        f'每款完整 APK 平均 100 MiB，全年共 **{downloads/1e8:.2f} 亿次下载**。'
        f'按 [{count} 款应用的实测比例](#真机基准)估算，以下收益仅计新增设备，未计存量设备的新装、重装和升级。', '',
        '| 现有分发方案 | 每次下载少传 | 每台新机少传 | 全年少传 | 按流量计费年省 | 按峰值带宽计费年省 |',
        '| --- | ---: | ---: | ---: | ---: | ---: |',
    ]
    for baseline, saved in [('原始 APK 直发', 100-wire100), ('直接 Zstd 压缩', direct100-wire100)]:
        annual_mib = downloads * saved
        traffic_cost = annual_mib / 1024 * .11
        avg_mbps = annual_mib * MIB * 8 / (365 * 86400) / 1e6
        bandwidth_cost = avg_mbps * 2 * .48 * 365
        lines.append(f'| {baseline} | {saved:.2f} MiB | {installs*saved:.1f} MiB | '
                     f'{annual_mib/2**30:.2f} PiB | **{traffic_cost/1e4:,.0f} 万元** | **{bandwidth_cost/1e4:,.0f} 万元** |')
    lines.extend(['', '两种计费方式独立估算。流量单价假设为 0.11 元/GiB，带宽单价为 0.48 元/(Mbps·天)，'
                  '按 365 天计算。带宽模型假设计费高峰时的带宽降幅为平均降幅的 2 倍。', '',
                  '**下载到可安装的时间。** 按先下载、再还原 100 MiB 原包估算。'
                  f'直接 Zstd 需下载 {direct100:.2f} MiB，StorePack 需下载 {wire100:.2f} MiB。'
                  '还原耗时取真机冷读实测值。', '',
                  '| 有效下载速度 | StorePack 下载并还原 | 比原始 APK 直发缩短 | 比直接 Zstd 缩短 |',
                  '| --- | ---: | ---: | ---: |'])
    for speed in (5, 10):
        ready = wire100 / speed + wire_s
        raw, zstd = 100 / speed, direct100 / speed + direct_s
        lines.append(f'| {speed} MiB/s | {ready:.2f} 秒 | **{raw-ready:.2f} 秒（{1-ready/raw:.2%}）** | '
                     f'**{zstd-ready:.2f} 秒（{1-ready/zstd:.2%}）** |')
    lines.extend(['', '边下载边还原时，网络和解码可以重叠。表中未计系统安装与首次启动。'])
    return '\n'.join(lines)


def overview_table(packages, methods, by_app, original, labels=LABELS):
    per_100_mib = 100 * MIB / original
    normalized = {}
    for method in methods:
        records = [by_app[p][method] for p in packages]
        download_mib = sum(r.wire_bytes for r in records) / MIB
        cold_seconds = sum(metric(r.cold, 'restore_ms') for r in records) / 1000
        normalized[method] = (download_mib * per_100_mib, cold_seconds * per_100_mib)
    baseline = normalized['zstd'][0]
    smallest = min(size for size, _ in normalized.values())
    fastest = min(elapsed for _, elapsed in normalized.values())
    lines = ['| 方案 | 下载量 | 较 Zstd 少传 | 冷读还原 |', '| --- | ---: | ---: | ---: |']
    for method, (size, elapsed) in normalized.items():
        saved = 1 - size / baseline
        saving = '基准' if method == 'zstd' else cell(saved, '{:.2%}', 1 - smallest / baseline)
        lines.append(table_row(labels[method], cell(size, '{:.2f} MiB', smallest),
                               saving, cell(elapsed, '{:.3f} 秒', fastest)))
    return lines


def render(apps, by_app):
    original, direct, _, wire = sizes(apps)
    fixed = tuple(a['package'] for a in apps)
    original_bytes = {a['package']: a['original_bytes'] for a in apps}
    lines = [f'**固定 {len(apps)} 款应用。** 每款下载一次，StorePack 0.5.0 相比直接 Zstd 共少传 '
             f'**{(direct-wire)/MIB:,.2f} MiB（{1-wire/direct:.2%}）**。按每 100 MiB 原始 APK 折算，'
             f'真机冷读还原比直接 Zstd 多用 **{cold_overhead_per_100_mib(apps):.3f} 秒**。', '']

    # Group by exact APK identities. A new comparison on a subset must not change the fixed cohort.
    groups = {}
    for method in LABELS:
        if method == 'sp04':
            continue
        verified = tuple(p for p in fixed if method in by_app[p] and by_app[p][method].status == 'verified')
        if verified and (verified == fixed or len(verified) > 1):
            groups.setdefault(verified, []).append(method)
    full = overview_table(fixed, groups.pop(fixed), by_app, original)
    if groups:
        lines += ['<details>', f'<summary>固定 {len(fixed)} 款，每 100 MiB 原包的结果</summary>', '',
                  *full, '', '</details>', '']
    else:
        lines += ['**每 100 MiB 原包的下载量与冷读还原耗时**', '', *full, '']
    for packages, methods in groups.items():
        lines += [f'**共同完成的 {len(packages)} 款应用，折算到每 100 MiB 原始 APK**', '',
                  *overview_table(packages, ['zstd', 'sp05', *methods], by_app,
                                  sum(original_bytes[p] for p in packages)), '']

    preflate = [row['preflate'] for row in by_app.values() if 'preflate' in row]
    if len(preflate) > 1:
        completed = sum(r.status == 'verified' for r in preflate)
        lines.append(f'preflate-rs 0.8.0 在 {len(preflate)} 款中完成 {completed} 款逐字节还原，每款取一次冷读。'
                     '直接 Zstd 和 StorePack 各取每款六轮中位数。')
    else:
        lines.append('直接 Zstd 和 StorePack 各取每款六轮中位数。')
    lines[-1] += '下载量和还原耗时各自求和，再按同一组原始 APK 的总字节数折算。冷读耗时计至写完 APK。'
    return '\n'.join(lines)


def app_tables(app, results):
    # The archived version belongs in the version comparison, not in the current defaults.
    current = {m: r for m, r in results.items() if m != 'sp04'}
    verified = [r for r in current.values() if r.status == 'verified']
    smallest = min(r.wire_bytes for r in verified)
    fastest = min(metric(r.cold, 'restore_ms') for r in verified)
    rss = [metric(r.cold, 'rss_kib') for r in verified]
    least_rss = min((value for value in rss if value is not None), default=None)
    lines = [f'<a name="{app_anchor(app)}"></a>', '',
             f'### {app["name"]} {app["version"]} · 原包 {app["original_bytes"]/MIB:.2f} MiB', '',
             '| 方案 | 下载大小 | 冷读还原 | 冷读峰值内存 |', '| --- | ---: | ---: | ---: |']
    for method, result in current.items():
        if result.status != 'verified':
            reason = {'encode_failed': '编码失败', 'restore_failed': '还原失败'}[result.status]
            lines.append(table_row(LABELS[method], reason, '—', '—'))
            continue
        lines.append(table_row(LABELS[method], cell(result.wire_bytes, '{:,.2f} MiB', smallest, MIB),
                               cell(metric(result.cold, 'restore_ms'), '{:,.0f} ms', fastest),
                               cell(metric(result.cold, 'rss_kib'), '{:.2f} MiB', least_rss, 1024)))

    lines += ['', '<details>', '<summary>热读、峰值 CPU、含刷盘耗时与 0.4.0 对照</summary>', '',
              f'0.4.0 的下载大小为 {app["sp04_bytes"]/MIB:.3f} MiB，0.5.0 为 {app["sp05_bytes"]/MIB:.3f} MiB'
              f'（v{app["format"][-1]}），差值为 {(app["sp05_bytes"]-app["sp04_bytes"])/1024:+.2f} KiB。'
              f'同轮配对的新版减旧版还原耗时差为冷读 {paired(app, "cold", "sp05", "sp04"):+.1f} ms、'
              f'热读 {paired(app, "warm", "sp05", "sp04"):+.1f} ms。', '',
              '| 方案 | 冷读还原 ms | 热读还原 ms | 冷读含刷盘 ms | 热读含刷盘 ms |',
              '| --- | ---: | ---: | ---: | ---: |']
    for method, result in results.items():
        if result.status == 'verified':
            times = [cell(metric(trials, key), '{:,.1f}') for key in ('restore_ms', 'synced_ms')
                     for trials in (result.cold, result.warm)]
            lines.append(table_row(LABELS[method], *times))

    lines += ['', '| 方案 | 冷读峰值 CPU | 热读峰值 CPU | 单轮最高 CPU | 单轮最高内存 |',
              '| --- | ---: | ---: | ---: | ---: |']
    for method, result in results.items():
        if result.status == 'verified':
            trials = result.cold + result.warm
            cpu = [cell(metric(t, 'peak_cpu_pct_20ms'), '{:.1f}%') for t in (result.cold, result.warm)]
            lines.append(table_row(LABELS[method], *cpu,
                                   cell(metric(trials, 'peak_cpu_pct_20ms', max), '{:.1f}%'),
                                   cell(metric(trials, 'rss_kib', max), '{:.2f} MiB', divisor=1024)))
    return [*lines, '', '</details>', '']


def resource_table(by_app):
    lines = []
    for cache, label in CACHES.items():
        lines += [f'**{label}**', '', '| 方案 | 典型峰值 CPU | 单轮最高 CPU | 典型峰值内存 | 单轮最高内存 |',
                  '| --- | ---: | ---: | ---: | ---: |']
        for method in LABELS:
            samples = [getattr(row[method], cache) for row in by_app.values() if method in row]
            samples = [group for group in samples if group]
            if not samples or (len(samples) == 1 and len(by_app) > 1):
                continue
            cells = []
            for key, pattern, divisor in [('peak_cpu_pct_20ms', '{:.1f}%', 1), ('rss_kib', '{:.2f} MiB', 1024)]:
                typical = [metric(group, key) for group in samples]
                typical = [v for v in typical if v is not None]
                maximum = metric(itertools.chain.from_iterable(samples), key, max)
                cells.extend([cell(median(typical) if typical else None, pattern, divisor=divisor),
                              cell(maximum, pattern, divisor=divisor)])
            lines.append(table_row(LABELS[method], *cells))
        lines.append('')
    return lines


def details(apps, by_app):
    original, direct, old, new = sizes(apps)
    temperatures = [s['battery_c'] for a in apps for s in a['thermal']]
    lines = ['# Android 真机逐应用对比', '',
             '同一台 REDMI K80 Ultra（Android 17、ARM64），同一批已签名的 base APK，Zstd 1.5.7、等级 19。'
             '直接 Zstd 与两版 StorePack 均顺序写入 APK，每款冷、热各测六轮，表中耗时与峰值内存取各自中位数。'
             'StorePack 0.5.0 使用默认 4 线程、40 MiB 共享预算，0.4.0 使用 4 线程、32 MiB。'
             '[首页总览](../../README.md#真机基准) · [测量方法与逐轮记录](README.md)', '']
    preflate = [r['preflate'] for r in by_app.values() if 'preflate' in r]
    if preflate:
        valid = [r for r in preflate if r.cold]
        cpu_samples = sum(metric(r.cold, 'peak_cpu_pct_20ms') is not None for r in valid)
        lines += [f'preflate-rs 逐字节还原 {len(valid)}/{len(preflate)} 款，每款冷读一次，'
                  f'其中 {cpu_samples} 款有完整 CPU 调度记录。失败项标明阶段，未测的热读和缺失的 CPU 采样以「—」表示。'
                  '[补测数据](preflate-once.json)', '']
    lines += ['## 逐应用结果', '',
              ' · '.join(f'[{a["name"]}](#{app_anchor(a)})' for a in apps), '',
              '冷读还原计至写完 APK，含刷盘耗时包括同步落盘和关闭文件。峰值内存为进程 RSS 高水位。'
              '峰值 CPU 取连续 20 ms 内所有线程的最高总占用，100% 对应一个逻辑核。单轮最高值覆盖该方案实测的冷、热轮次。', '']
    for app in apps:
        lines.extend(app_tables(app, by_app[app['package']]))

    lines += ['## 汇总与版本回归', '',
              f'固定 {len(apps)} 款各分发一次，原包共 {original/MIB:,.2f} MiB，直接 Zstd 为 {direct/MIB:,.2f} MiB，'
              f'StorePack 0.5.0 为 {new/MIB:,.2f} MiB。', '',
              f'全部 {len(apps)} 款的真机测试先计算 0.5.0 与直接 Zstd 在同一轮的耗时差，再在每款应用内和各应用间依次取中位数。'
              f'额外还原耗时为 **冷读 {paired_overhead_ms(apps, "cold"):.0f} ms**、'
              f'**热读 {paired_overhead_ms(apps, "warm"):.0f} ms**。', '']
    smaller = sum(a['sp05_bytes'] < a['sp04_bytes'] for a in apps)
    larger = sum(a['sp05_bytes'] > a['sp04_bytes'] for a in apps)
    lines += [f'0.5.0 相对 0.4.0 有 {smaller} 款变小、{larger} 款变大、{len(apps)-smaller-larger} 款相同。'
              f'固定 {len(apps)} 款合计净省 {old-new:,} 字节。两版耗时按相同应用、缓存和轮次配对，'
              '先取每款应用的中位数，再跨应用取中位数。', '',
              '| 缓存 | 加快 | 变慢 | 耗时差 | 相对变化 |', '| --- | ---: | ---: | ---: | ---: |']
    for cache, label in CACHES.items():
        deltas = [paired(a, cache, 'sp05', 'sp04') for a in apps]
        relative = median(paired(a, cache, 'sp05', 'sp04', relative=True) for a in apps)
        lines.append(table_row(label, str(sum(x < 0 for x in deltas)), str(sum(x > 0 for x in deltas)),
                               f'{median(deltas):+.1f} ms', f'{relative:+.1%}'))
    lines += ['', f'直接 Zstd 与两版 StorePack 共 {36*len(apps)} 次正式还原。'
              f'{len(temperatures)} 次设备热状态采样均为 0，电池温度 {min(temperatures):.1f}–{max(temperatures):.1f} °C。'
              '同一应用、同一缓存条件下，每种方案在三个执行位置各出现两次。', '', '## 峰值 CPU 和内存', '',
              '<details>', '<summary>查看各方案的典型峰值与所有轮次中的最高值</summary>', '',
              '典型值先在每款应用内取中位数，再对有采样的应用取中位数。单轮最高值取所有有效采样中的最大值。', '',
              *resource_table(by_app), '</details>', '']
    return '\n'.join(lines)


def verify_cpu(apps, path):
    from profile_metrics import occupancy
    with gzip.open(path, 'rt') as handle:
        traces = json.load(handle)['apps']
    if [a['package'] for a in apps] != [t['package'] for t in traces]:
        raise ValueError('CPU archive cohort differs from timing results')
    for app, trace in zip(apps, traces):
        formal_rows = [r for r in app['trials'] if r['round']]
        if len(trace['trials']) != len(formal_rows):
            raise ValueError('Incomplete CPU archive')
        for row, item in zip(formal_rows, trace['trials']):
            if (any(row[k] != item[k] for k in ('round','cache','codec'))
                    or item['duration_ns'] != row['boot_end_ns'] - row['boot_start_ns']):
                raise ValueError('CPU intervals do not match trial')
            for key, value in occupancy(item['slices'], item['duration_ns']).items():
                if abs(row[key]-value) > 1e-8:
                    raise ValueError(f"CPU measurement mismatch: {app['package']} {key}")


def verify_preflate_cpu(records, path):
    from profile_metrics import occupancy
    with gzip.open(path, 'rt') as handle:
        traces = json.load(handle)['apps']
    measured = {k for k, r in records.items() if r.get('peak_cpu_pct_20ms') is not None}
    if len(traces) != len(measured) or {t['package'] for t in traces} != measured:
        raise ValueError('preflate-rs scheduler traces differ from recorded samples')
    for item in traces:
        r = records[item['package']]
        duration = r['boot_end_ns'] - r['boot_start_ns']
        peak = occupancy(item['slices'], duration)['peak_cpu_pct_20ms']
        if item['duration_ns'] != duration or abs(peak - r['peak_cpu_pct_20ms']) > 1e-8:
            raise ValueError(f"preflate-rs peak CPU mismatch for {r['name']}")


def current_report(check_cpu):
    from v6 import score
    apps = score.load()
    run = json.loads((score.HERE / 'run.json').read_text())
    # Match the one-off preflate-rs records to the very same signed APKs.
    baseline = {
        'device': {key: run[key] for key in ('model', 'android', 'soc', 'abi')},
        'level': run['level'], 'zstd_version': run['zstd'],
        'applications': [dict(package=a['package'], name=a['name'], version=a['version'],
                              original_bytes=a['apk_bytes'], input_sha256={'source': a['apk_sha256']})
                         for a in apps[:20]],
    }
    preflate = load_preflate(HERE / 'preflate-once.json', baseline)
    if check_cpu:
        verify_cpu(apps, score.HERE / 'cpu-slices.json.gz')
        verify_preflate_cpu(preflate, HERE / 'preflate-once-cpu-slices.json.gz')
    subset = [a for a in apps[:20] if preflate[a['package']]['status'] == 'verified']
    if len(subset) != 15:
        raise ValueError('Expected 15 validated preflate-rs cases')
    reference = {}
    for app in subset:
        package = app['package']
        entry = preflate[package]
        reference[package] = {
            'zstd': Measurement(app['zstd_bytes'], formal(app, 'cold', 'zstd'), []),
            'v6': Measurement(app['apkr_bytes'], formal(app, 'cold', 'v6'), []),
            'preflate': Measurement(entry['wire_bytes'], [entry], []),
        }
    table = overview_table(list(reference), ('zstd', 'v6', 'preflate'), reference,
                           score.total(subset, 'apk_bytes'), {**LABELS, 'v6': 'StorePack 0.6.0'})
    savings = benefits(len(apps), score.total(apps, 'apk_bytes'),
                       score.total(apps, 'zstd_bytes'), score.total(apps, 'apkr_bytes'),
                       score.scale(apps, 'cold_zstd_restore_ms') / 1000,
                       score.scale(apps, 'cold_v6_restore_ms') / 1000)
    products = {score.HERE / 'results.md': score.results_md(apps),
                score.HERE / 'results.csv': score.csv_results(apps)}
    return score.intro(apps), savings, score.benchmark(apps, table), products


def custom_report(path, check_cpu):
    # Retain the --data interface for files produced by three_way.py.
    baseline = json.loads(path.read_text())
    recorded = baseline['applications']
    validate(recorded)
    apps = selected_apps(recorded)
    if not apps:
        raise ValueError('no applications selected for the benchmark')
    supplemental = path.with_name('preflate-once.json')
    preflate = load_preflate(supplemental, baseline) if supplemental.is_file() else None
    if check_cpu:
        verify_cpu(recorded, path.with_name('three-way-cpu-slices.json.gz'))
        if preflate:
            verify_preflate_cpu(preflate, path.with_name('preflate-once-cpu-slices.json.gz'))
    by_app = collect_measurements(apps, preflate)
    products = {path.with_name('three-way.md'): details(apps, by_app)}
    published = selected_apps(json.loads(DATA.read_text())['applications']) if DATA.is_file() else []
    top_suite = {a['package'] for a in apps} == {a['package'] for a in published}
    overview = intro(apps, top_suite=top_suite)
    orig, direct, _, wire = sizes(apps)
    savings = benefits(len(apps), orig, direct, wire, cold_seconds_per_100_mib(apps, 'zstd'),
                       cold_seconds_per_100_mib(apps, 'sp05'))
    return overview, savings, render(apps, by_app), products


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--data', type=Path, help='Optional custom input produced by three_way.py')
    group = parser.add_mutually_exclusive_group()
    group.add_argument('--check', type=Path, metavar='README')
    group.add_argument('--write', type=Path, metavar='README')
    parser.add_argument('--verify-cpu', action='store_true')
    args = parser.parse_args()
    if args.data:
        overview, savings, benchmark, products = custom_report(args.data, args.verify_cpu)
    else:
        overview, savings, benchmark, products = current_report(args.verify_cpu)
    path = args.check or args.write
    if not path:
        print(benchmark)
        return
    content = path.read_text(encoding='utf-8')
    for name, body in [('summary', overview), ('benefits', savings), ('benchmark', benchmark)]:
        start, end = [f'<!-- android-{name}-{side} -->' for side in ('start', 'end')]
        before, rest = content.split(start)
        _, after = rest.split(end)
        content = before + start + '\n\n' + body + '\n\n' + end + after
    products[path] = content
    for target, text in products.items():
        if args.write:
            target.write_text(text, encoding='utf-8')
        elif not target.exists() or target.read_text(encoding='utf-8') != text:
            raise SystemExit(f'{target} differs from measured trials')


if __name__ == '__main__':
    main()
