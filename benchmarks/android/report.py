"""Reproduce the Android benchmark tables from interleaved on-device trials."""
import argparse
import gzip
import itertools
import json
from pathlib import Path
from statistics import median

HERE = Path(__file__).resolve().parent
DATA = HERE / 'three-way.json'
MIB = 1 << 20
METHODS = {'zstd': '直接 Zstd', 'sp04': 'StorePack 0.4.0', 'sp05': 'StorePack 0.5.0'}
CACHES = {'cold': '冷读', 'warm': '热读'}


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


def resource_table(apps, methods, preflate=None):
    sampling = ('直接 Zstd 和 StorePack 的典型值先取每款六轮中位数，再跨应用取中位数。'
                'preflate-rs 的典型值取各款单次冷读峰值的中位数。' if preflate
                else '典型值先取每款六轮的中位数，再跨应用取中位数。')
    lines = [sampling + '单轮最高值取各方案已采集的最大值。', '',
             '| 输入缓存 | 解码器 | 典型峰值 CPU | 单轮最高 CPU | 典型峰值 RSS | 单轮最高 RSS |',
             '| --- | --- | ---: | ---: | ---: | ---: |']
    for cache, label in CACHES.items():
        for codec in methods:
            samples = [formal(a, cache, codec) for a in apps]
            def summary(key):
                return (median(median(r[key] for r in group) for group in samples),
                        max(r[key] for group in samples for r in group))
            cpu, cpu_max = summary('peak_cpu_pct_20ms')
            rss, rss_max = summary('rss_kib')
            lines.append(f'| {label} | {METHODS[codec]} | {cpu:.1f}% | {cpu_max:.1f}% | '
                         f'{rss/1024:.2f} MiB | {rss_max/1024:.2f} MiB |')
        if cache == 'cold' and preflate:
            valid = [r for r in preflate.values() if r['status'] == 'verified']
            cpu = [r['peak_cpu_pct_20ms'] for r in valid if r['peak_cpu_pct_20ms'] is not None]
            rss = [r['rss_kib']/1024 for r in valid]
            if rss:
                cpu_stats = f'{median(cpu):.1f}% | {max(cpu):.1f}%' if cpu else '— | —'
                lines.append(f'| 冷读（单次） | preflate-rs | {cpu_stats} | {median(rss):.2f} MiB | {max(rss):.2f} MiB |')
    if preflate:
        valid = [r for r in preflate.values() if r['status'] == 'verified']
        ncpu = sum(r['peak_cpu_pct_20ms'] is not None for r in valid)
        lines += ['', f'preflate-rs 的 RSS 统计覆盖 {len(valid)} 款成功还原的应用，CPU 统计覆盖其中有调度记录的 {ncpu} 款。']
    return lines


def intro(cohort):
    orig, direct, _, wire = sizes(cohort)
    delta = median(paired(a,'cold','sp05','zstd') for a in cohort)/1000
    return (f'StorePack APK 是面向 Android 应用商店全量分发的无损压缩库。服务端利用 APK 内已有的 DEFLATE 结构压缩下载包，'
            f'客户端多线程流式还原，输出与原始签名 APK 逐字节一致。在 {len(cohort)} 款应用上，0.5.0 的下载总量比原包小 '
            f'**{(1-wire/orig):.2%}**，比直接 Zstd 再小 **{(1-wire/direct):.2%}**。'
            f'真机冷读时，相对直接 Zstd 的额外还原耗时中位数为 **{delta:.2f} 秒**。')


def benefits(cohort):
    orig, direct, _, wire = sizes(cohort)
    direct100, wire100 = 100*direct/orig, 100*wire/orig
    shipments = 165_200_000
    installs = 30
    downloads = shipments * installs
    lines = [
        '**只算新增手机的首次安装。** 小米 2025 年全球智能手机出货量为 **1.652 亿台**。取这个出货规模，'
        f'假设每台新机从应用商店下载 {installs} 款应用，每款交付一个平均 100 MiB 的完整 APK，'
        f'对应 **{downloads/1e8:.2f} 亿次下载**。出货量来自年报，安装次数、分发渠道和包大小是本模型的假设。'
        '[小米集团 2025 年报，第 12 页](https://ir.mi.com/system/files-encrypted/nasdaq_kms/assets/2026/04/28/5-29-08/Xiaomi%202025%20AR_EN.pdf#page=14)', '',
        f'按 {len(cohort)} 款应用的实测总字节比例折算，100 MiB 原包经直接 Zstd 压缩后为 {direct100:.2f} MiB，'
        f'经 StorePack 压缩后为 {wire100:.2f} MiB。两种 CDN 计费方式分别估算。[实测样本与方法](#真机基准)', '',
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
    direct_s, wire_s = [sum(time_ms(a,'cold',codec) for a in cohort)*100*MIB/orig/1000
                        for codec in ('zstd','sp05')]
    lines.extend(['', '**这是只计新增设备的保守估算。** 存量手机上的新装、重装、全量升级，以及差分升级回退到全量包，'
                  '都会增加可节省的流量。覆盖这些场景后，商店的实际收益可以远高于表中数值。'
                  '按流量计费时，在包大小、压缩比例和单价相同的条件下，完整 APK 下载量翻倍，节省的费用也翻倍。', '',
                  '流量按 0.11 元/GiB，1 PiB = 2³⁰ MiB。带宽按 0.48 元/(Mbps·天)、全年 365 天估算，'
                  '假设节省的流量与商店计费高峰重合，峰值带宽降幅为平均降幅的 2 倍。'
                  '商店可用自身渠道的完整 APK 下载量、包体分布和 CDN 合同单价替换这些假设。', '',
                  '**从下载到可安装。** 假设先下载、再还原，耗时等于下载大小除以有效下载速度，再加上端侧还原耗时。'
                  '将各应用冷读还原的六轮中位数相加，按原包总大小折算到每 100 MiB，'
                  f'直接 Zstd 约需 {direct_s:.3f} 秒，StorePack 约需 {wire_s:.3f} 秒。原包直发可直接交给安装器。', '',
                  '| 有效下载速度 | StorePack 下载并还原 | 比原始 APK 直发缩短 | 比直接 Zstd 缩短 |',
                  '| --- | ---: | ---: | ---: |'])
    for speed in (5,10):
        ready = wire100/speed + wire_s
        lines.append(f'| {speed} MiB/s | {ready:.2f} 秒 | **{100/speed-ready:.2f} 秒** | '
                     f'**{direct100/speed+direct_s-ready:.2f} 秒** |')
    lines.extend(['', '表中时间为串行模型估算。边下载边还原时，网络与解码可以重叠，端到端收益取决于商店的下载和安装链路。'])
    return '\n'.join(lines)


def render(apps, preflate=None):
    cohort = [a for a in apps if a['headline']]
    orig, direct, _, wire = sizes(cohort)
    cold_delta = median(paired(a,'cold','sp05','zstd') for a in cohort)
    warm_delta = median(paired(a,'warm','sp05','zstd') for a in cohort)
    lines = [
        f'{len(cohort)} 款应用各下载一次，原始 APK 合计 **{orig/MIB:,.2f} MiB**，直接 Zstd 为 **{direct/MIB:,.2f} MiB**，'
        f'StorePack 0.5.0 为 **{wire/MIB:,.2f} MiB**。相对原包节省 **{1-wire/orig:.2%}**，相对直接 Zstd 再省 '
        f'**{(direct-wire)/MIB:,.2f} MiB（{1-wire/direct:.2%}）**。先计算同一应用、同一轮相对 Zstd 的额外耗时，再按应用取中位数，'
        f'冷读为 **{cold_delta:.0f} ms**，热读为 **{warm_delta:.0f} ms**。', '',
    ]
    common = [a for a in cohort if preflate and preflate[a['package']]['status'] == 'verified']
    if preflate:
        completed = sum(r['status'] == 'verified' for r in preflate.values())
        paragraph = (f'微软 preflate-rs 0.8.0 + Zstd 19 在 {completed}/{len(apps)} 款上完成逐字节还原。'
                     '其冷读耗时为单次测量，直接 Zstd 和 StorePack 取原六轮中位数。')
        if common:
            direct_bytes = sum(a['zstd_bytes'] for a in common)
            preflate_bytes = sum(preflate[a['package']]['wire_bytes'] for a in common)
            storepack_bytes = sum(a['sp05_bytes'] for a in common)
            paragraph += (f'剔除中国版亚马逊后，在三种方案均成功的 {len(common)} 款上，'
                          f'相对直接 Zstd，preflate-rs 合计节省 **{1-preflate_bytes/direct_bytes:.2%}**，'
                          f'StorePack 节省 **{1-storepack_bytes/direct_bytes:.2%}**。')
        lines += [paragraph, '']
    columns = ['应用', '版本', '原包 MiB', 'Zstd MiB', 'StorePack 0.5.0 MiB', 'StorePack 较 Zstd 节省']
    if preflate:
        columns.append('preflate-rs MiB')
    columns += ['冷读 Zstd ms', '冷读 StorePack ms']
    if preflate:
        columns.append('冷读 preflate-rs ms（单次）')
    lines += ['| ' + ' | '.join(columns) + ' |', '| --- | --- |' + ' ---: |' * (len(columns)-2)]
    for a in apps:
        z, v = a['zstd_bytes'], a['sp05_bytes']
        cells = [a['name'], a['version'], f"{a['original_bytes']/MIB:.2f}", f'{z/MIB:.2f}', f'{v/MIB:.2f}', f'{1-v/z:.2%}']
        if preflate:
            r = preflate[a['package']]
            cells.append(preflate_size(r))
        cells += [f"{time_ms(a,'cold','zstd'):.0f}", f"{time_ms(a,'cold','sp05'):.0f}"]
        if preflate:
            cells.append(f"{r['restore_ms']:.0f}" if r['status'] == 'verified' else '—')
        lines.append('| ' + ' | '.join(cells) + ' |')
    resources = resource_table(apps, ('zstd','sp05'), preflate)
    lines += ['', f'**{len(apps)} 款真机样本的资源占用。** ' + resources[0], *resources[1:]]
    return '\n'.join(lines)


def preflate_size(row):
    if row['status'] == 'verified':
        return f"{row['wire_bytes']/MIB:.2f}"
    return '编码失败' if row['status'] == 'encode_failed' else '还原失败'


def details(apps, preflate=None):
    cohort = [a for a in apps if a['headline']]
    old, new = sizes(cohort)[2:]
    smaller = sum(a['sp05_bytes'] < a['sp04_bytes'] for a in apps)
    larger = sum(a['sp05_bytes'] > a['sp04_bytes'] for a in apps)
    temperatures = [s['battery_c'] for a in apps for s in a['thermal']]
    lines = ['# Android 顺序流三方对照', '',
             f'{len(apps)} 款签名 base APK，同一台手机，同一轮依次执行三种方案。直接 Zstd 使用单帧单线程，'
             '0.4.0 顺序流使用 4 线程和 32 MiB 分包预算，0.5.0 顺序流使用默认 4 线程和 40 MiB。'
             '三种方案均写入普通文件。表中每个时间是相应应用、方案和缓存条件的六轮中位数，单位为毫秒。'
             '[方法与原始数据](README.md)', '',
             f'共 {36*len(apps)} 次正式还原。{len(temperatures)} 次热状态采样均为 0，'
             f'电池温度范围为 {min(temperatures):.1f}–{max(temperatures):.1f} °C。'
             '同一应用、同一缓存条件下，每种方案在三个执行位置各出现两次。', '',
             '## 下载大小', '',
             f'相对 0.4.0，0.5.0 有 {smaller} 款变小、{larger} 款变大、{len(apps)-smaller-larger} 款相同。'
             f'沿用剔除中国版亚马逊的 {len(cohort)} 款口径，0.5.0 合计净省 {old-new:,} 字节。', '',
             '| 应用 | 版本 | 0.5.0 格式 | Zstd MiB | 0.4.0 MiB | 0.5.0 MiB | 新减旧 KiB |',
             '| --- | --- | --- | ---: | ---: | ---: | ---: |']
    for a in apps:
        lines.append(f"| {a['name']} | {a['version']} | v{a['format'][-1]} | {a['zstd_bytes']/MIB:.3f} | "
                     f"{a['sp04_bytes']/MIB:.3f} | {a['sp05_bytes']/MIB:.3f} | {(a['sp05_bytes']-a['sp04_bytes'])/1024:+.2f} |")
    lines += ['', '## 顺序还原耗时', '']
    for cache, label in CACHES.items():
        deltas = [paired(a, cache, 'sp05', 'sp04') for a in apps]
        fast = sum(x < 0 for x in deltas)
        slow = sum(x > 0 for x in deltas)
        relative = median(paired(a, cache, 'sp05', 'sp04', relative=True) for a in apps)
        lines.append(f'{label}下，0.5.0 相对 0.4.0 有 **{fast} 款加快、{slow} 款变慢**。'
                     f'同轮耗时差先在每款应用内取中位数，再跨 {len(apps)} 款取中位数，为 **{median(deltas):+.1f} ms**。'
                     f'同样方法计算的相对耗时变化为 **{relative:+.1%}**。')
        lines.append('')
    lines += ['绝对耗时按各方案分别取中位数。「新减旧」按同一轮配对，负值表示新版较快。微小的耗时差仍受设备波动影响。',
              '', '| 应用 | 冷 Zstd | 冷 0.4.0 | 冷 0.5.0 | 冷新减旧 | 热 Zstd | 热 0.4.0 | 热 0.5.0 | 热新减旧 |',
              '| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |']
    for a in apps:
        values = []
        for cache in CACHES:
            values.extend(f'{time_ms(a,cache,m):.1f}' for m in METHODS)
            values.append(f"{paired(a,cache,'sp05','sp04'):+.1f}")
        lines.append(f"| {a['name']} | " + ' | '.join(values) + ' |')
    lines += ['', '## 峰值 CPU 和内存', '', *resource_table(apps, METHODS), '',
              '下表列出每款应用三种方案在冷读、热读共 12 次正式还原中的最高值。', '',
              '| 应用 | Zstd RSS MiB | 0.4.0 RSS MiB | 0.5.0 RSS MiB | Zstd CPU | 0.4.0 CPU | 0.5.0 CPU |',
              '| --- | ---: | ---: | ---: | ---: | ---: | ---: |']
    for a in apps:
        runs = [[r for c in CACHES for r in formal(a,c,m)] for m in METHODS]
        nums = [f"{max(r['rss_kib'] for r in g)/1024:.2f}" for g in runs]
        nums += [f"{max(r['peak_cpu_pct_20ms'] for r in g):.1f}%" for g in runs]
        lines.append(f"| {a['name']} | " + ' | '.join(nums) + ' |')
    if preflate:
        lines += ['', '## 微软 preflate-rs 单次冷读', '',
                  '同一批签名 APK 和同一台手机。每份成功生成的完整容器冷读还原一次，抖音取前次的首轮正式冷读。'
                  '同步刷盘另计，CPU 峰值使用 20 ms 窗口。失败项保留在清单中。[补测数据](preflate-once.json)', '',
                  '| 应用 | preflate-rs MiB | 写完 APK ms | 含刷盘 ms | 峰值 RSS MiB | 峰值 CPU |',
                  '| --- | ---: | ---: | ---: | ---: | ---: |']
        for a in apps:
            r = preflate[a['package']]
            cells = [a['name'], preflate_size(r)]
            if r['status'] == 'verified':
                cpu = r['peak_cpu_pct_20ms']
                cells += [f"{r['restore_ms']:.1f}", f"{r['synced_ms']:.1f}", f"{r['rss_kib']/1024:.2f}",
                          f'{cpu:.1f}%' if cpu is not None else '—']
            else:
                cells += ['—'] * 4
            lines.append('| ' + ' | '.join(cells) + ' |')
    return '\n'.join(lines) + '\n'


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


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--data', type=Path, default=DATA)
    group = parser.add_mutually_exclusive_group()
    group.add_argument('--check', type=Path, metavar='README')
    group.add_argument('--write', type=Path, metavar='README')
    parser.add_argument('--verify-cpu', action='store_true')
    args = parser.parse_args()
    baseline = json.loads(args.data.read_text())
    apps = baseline['applications']
    validate(apps)
    supplemental = args.data.with_name('preflate-once.json')
    preflate = load_preflate(supplemental, baseline) if supplemental.is_file() or args.data.resolve() == DATA else None
    if args.verify_cpu:
        verify_cpu(apps, args.data.with_name('three-way-cpu-slices.json.gz'))
        if preflate:
            verify_preflate_cpu(preflate, args.data.with_name('preflate-once-cpu-slices.json.gz'))
    path = args.check or args.write
    if not path:
        print(render(apps, preflate))
        return
    original = path.read_text()
    content = original
    cohort = [a for a in apps if a['headline']]
    for name, body in [('summary',intro(cohort)), ('benefits',benefits(cohort)), ('benchmark',render(apps, preflate))]:
        start, end = [f'<!-- android-{name}-{side} -->' for side in ('start','end')]
        before, rest = content.split(start)
        _, after = rest.split(end)
        content = before + start + '\n\n' + body + '\n\n' + end + after
    detail_path = args.data.with_name('three-way.md')
    detail = details(apps, preflate)
    if args.write:
        path.write_text(content)
        detail_path.write_text(detail)
    elif original != content or not detail_path.exists() or detail_path.read_text() != detail:
        raise SystemExit('Benchmark documentation differs from measured trials')


if __name__ == '__main__':
    main()
