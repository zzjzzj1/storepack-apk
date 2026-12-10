"""Render the published Android benchmark tables from the retained formal trials."""
import argparse
import json
from pathlib import Path
from statistics import median

DATA = Path(__file__).with_name('results.json')
START = '<!-- android-benchmark-start -->'
END = '<!-- android-benchmark-end -->'
MIB = 1 << 20


def metric(app, batch, cache, codec, key, aggregate=median):
    rows = [r for r in app[batch] if r['cache'] == cache and r['codec'] == codec]
    if sorted(r['round'] for r in rows) != list(range(1, 7)):
        raise ValueError(f"Incomplete {batch} trials for {app['package']}")
    for r in rows:
        expected = r['total_pages'] if cache == 'warm' else 0
        if r['resident_pages'] != expected or not r['byte_compared']:
            raise ValueError('Failed cache or byte comparison')
    return aggregate(r[key] for r in rows)


def render(apps):
    orig, direct, wire = (sum(a[k] for a in apps)
                          for k in ('original_bytes', 'zstd_bytes', 'v4_bytes'))
    def cold(a, codec):
        return metric(a, 'timing', 'cold', codec, 'restore_ms')
    delta = median(cold(a, 'v4') - cold(a, 'zstd') for a in apps)
    lines = [
        f'{len(apps)} 款应用各下载一次，原始 APK 合计 **{orig / MIB:,.2f} MiB**，'
        f'直接 Zstd 为 **{direct / MIB:,.2f} MiB**，StorePack 为 **{wire / MIB:,.2f} MiB**。'
        f'相对原包节省 **{100 * (orig - wire) / orig:.2f}%**，相对直接 Zstd 再省 '
        f'**{(direct - wire) / MIB:,.2f} MiB（{100 * (direct - wire) / direct:.2f}%）**。'
        f'按应用配对，冷读还原额外耗时的中位数为 **{delta:.0f} ms**。', '',
        '| 应用 | 版本 | 原包 MiB | Zstd MiB | StorePack MiB | 较 Zstd 节省 | 冷读 Zstd ms | 冷读 StorePack ms |',
        '| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |',
    ]
    for a in apps:
        z, v = a['zstd_bytes'], a['v4_bytes']
        lines.append(f"| {a['name']} | {a['version']} | {a['original_bytes']/MIB:.2f} | "
                     f"{z/MIB:.2f} | {v/MIB:.2f} | {100*(z-v)/z:.2f}% | "
                     f"{cold(a,'zstd'):.0f} | {cold(a,'v4'):.0f} |")
    lines.extend(['', '每款每项先取六轮中位数，再对所有应用取中位数。「单轮最高」取全部正式资源轮次的最大值。', '',
                  '| 输入缓存 | 解码器 | 典型峰值 CPU | 单轮最高 CPU | 典型峰值 RSS | 单轮最高 RSS |',
                  '| --- | --- | ---: | ---: | ---: | ---: |'])
    for cache, label in [('cold', '冷读'), ('warm', '热读')]:
        for codec, desc in [('zstd', 'Zstd · 单线程'), ('v4', 'StorePack · 4 个工作线程')]:
            def summarize(key):
                return (median(metric(a, 'resources', cache, codec, key) for a in apps),
                        max(metric(a, 'resources', cache, codec, key, max) for a in apps))
            cpu, high_cpu = summarize('peak_cpu_pct_20ms')
            rss, high_rss = summarize('rss_kib')
            lines.append(f'| {label} | {desc} | {cpu:.1f}% | {high_cpu:.1f}% | '
                         f'{rss/1024:.2f} MiB | {high_rss/1024:.2f} MiB |')
    return '\n'.join(lines)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    group = parser.add_mutually_exclusive_group()
    group.add_argument('--check', type=Path)
    group.add_argument('--write', type=Path)
    args = parser.parse_args()
    body = render(json.loads(DATA.read_text(encoding='utf-8'))['applications'])
    path = args.check or args.write
    if path:
        before, rest = path.read_text(encoding='utf-8').split(START)
        current, after = rest.split(END)
        expected = '\n\n' + body + '\n\n'
        if args.write:
            path.write_text(before + START + expected + END + after, encoding='utf-8')
        elif current != expected:
            raise SystemExit('Benchmark tables differ from published measurements')
    else:
        print(body)
