"""Run and resume the three-codec Android benchmark. See benchmarks/android/README.md."""
import argparse
from contextlib import ExitStack
from datetime import datetime
import gzip
import hashlib
import io
import itertools
import json
import random
import re
import shlex
import shutil
import subprocess
import time
from pathlib import Path

from profile_metrics import occupancy, require, sched_slices
from report import selected_apps, validate

METHODS = ('zstd', 'sp04', 'sp05')
HERE = Path(__file__).resolve().parent
LABEL = {'zstd': 'Zstd', 'sp04': '0.4.0', 'sp05': '0.5.0'}


def digest(path):
    checksum = hashlib.sha256()
    with Path(path).open('rb') as stream:
        for chunk in iter(lambda: stream.read(2 << 20), b''):
            checksum.update(chunk)
    return checksum.hexdigest()


def save(path, data):
    tmp = path.with_suffix('.partial')
    tmp.write_text(json.dumps(data, ensure_ascii=False, indent=2) + '\n')
    tmp.replace(path)


def schedule(index):
    rng = random.Random(40519 + index)
    sequences = list(itertools.permutations(METHODS))
    orders = {cache: rng.sample(sequences, 1) + rng.sample(sequences, 6)
              for cache in ('cold', 'warm')}
    rows = []
    for r in range(7):
        caches = ('cold', 'warm') if (index + r) % 2 else ('warm', 'cold')
        for cache in caches:
            for pos, method in enumerate(orders[cache][r], 1):
                rows.append((r, pos, cache, method))
    return rows


class Phone:
    def __init__(self, serial):
        self.adb = ['adb', '-s', serial]

    def shell(self, *args, check=True):
        result = subprocess.run(self.adb + ['shell', shlex.join(map(str, args))], check=check,
                                text=True, stdout=subprocess.PIPE, timeout=120)
        return result.stdout.strip()

    def push(self, src, dst):
        subprocess.run(self.adb + ['push', '-Z', str(src), dst], check=True,
                       stdout=subprocess.DEVNULL, timeout=240)

    def pull(self, src, dst):
        subprocess.run(self.adb + ['pull', src, str(dst)], check=True,
                       stdout=subprocess.DEVNULL, timeout=120)

    def push_verified(self, src, dst, expected):
        self.push(src, dst)
        actual = self.shell('sha256sum', dst).split()[0]
        require(actual == expected, f'Uploaded file digest differs: {dst}')


def watch(phone, command, plan, app, progress, log_path):
    rows, states = [], []
    row = None
    complete = False
    with ExitStack() as stack:
        proc = stack.enter_context(subprocess.Popen(
            phone.adb + ['shell', shlex.join(command)], stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT, text=True, bufsize=1))
        stack.callback(proc.kill)
        raw = stack.enter_context(log_path.open('w'))
        for line in proc.stdout:
            raw.write(line)
            raw.flush()
            line = line.strip()
            if line.startswith('trial '):
                _, r, pos, cache, codec = line.split()
                require(row is None and len(rows) < len(plan) and
                        (int(r), int(pos), cache, codec) == plan[len(rows)],
                        f'Unexpected trial order: {line}')
                row = dict(round=int(r), position=int(pos), cache=cache, codec=codec)
            elif line.startswith('state '):
                _, when, temp, thermal = line.split()
                states.append(dict(when=when, battery_c=int(temp)/10, thermal_status=int(thermal)))
            elif line == 'cooling':
                progress('等待手机恢复正常热状态')
            elif line.startswith('{'):
                event = json.loads(line)
                if event['kind'] == 'cache':
                    expected = event['total_pages'] if row['cache'] == 'warm' else 0
                    require(event['resident_pages'] == expected and event['cache'] == row['cache'],
                            f"Input cache mismatch for {row['codec']}: {event}")
                    row.update(resident_pages=event['resident_pages'], total_pages=event['total_pages'])
                else:
                    require(event['kind'] == 'run' and event['arch'] == 'aarch64'
                            and event['zstd_version'] == '1.5.7', 'Unexpected decoder build')
                    require(event['output_bytes'] == app['original_bytes'] and
                            event['input_bytes'] == app[row['codec']+'_bytes'],
                            f"Decoder byte count differs for {row['codec']}")
                    require(event['threads'] == {'zstd':1, 'sp04':4, 'sp05':0}[row['codec']]
                            and event['mode'] == ('zstd' if row['codec'] == 'zstd' else 'stream'),
                            f"Unexpected decoder configuration for {row['codec']}")
                    require(0 < event['first_write_ms'] <= event['restore_ms'] <= event['synced_ms'],
                            'Decoder reported inconsistent wall time')
                    row.update({k: v for k, v in event.items() if k not in ('kind','arch','zstd_version','mode','threads')})
            elif line == 'verified':
                require(row['total_pages'] and row['rss_kib'] and row['boot_end_ns'] > row['boot_start_ns'],
                        'Missing page, RSS or timing data for a verified output')
                row['byte_compared'] = True
                rows.append(row)
                cache = '热' if row['cache']=='warm' else '冷'
                phase = f"第 {row['round']}/6 轮" if row['round'] else '预热'
                progress(f"{phase} {cache}读 {LABEL[row['codec']]}  {row['restore_ms']:.1f} ms  "
                         f"RSS {row['rss_kib']/1024:.1f} MiB  逐字节通过")
                row = None
            elif line == 'complete':
                complete = True
        code = proc.wait()
    if code:
        raise RuntimeError(f'phone exit {code}: '+log_path.read_text()[-700:])
    if not complete or len(rows) != 42 or len(states) != 8 or any(s['thermal_status'] for s in states):
        raise RuntimeError(f'incomplete app measurements: {log_path}')
    return rows, states


def collect(work, entries):
    """Assemble complete, verified apps in manifest order. No phone or source APK is needed."""
    apps = []
    traces = []
    dates = []
    for entry in entries:
        folder = work / entry['id']
        result_file = folder / 'results.json'
        app = json.loads(result_file.read_text())
        if (app['id'], app['package']) != (entry['id'], entry['package']):
            raise ValueError(f"Unexpected result in {folder}")
        for key in ('source', *METHODS):
            expected = entry.get(key+'_sha256')
            if expected and expected != app['input_sha256'][key]:
                raise ValueError(f"Unexpected {key} input in {folder}")
        apps.append(app)
        dates.append(datetime.fromtimestamp(result_file.stat().st_mtime).date().isoformat())
        with gzip.open(folder / 'slices.json.gz', 'rt') as handle:
            traces.append(dict(package=app['package'], trials=json.load(handle)))
    validate(apps)
    builds = {name: digest(work / name) for name in
              ('bench', 'lib04/libapk_replay.so', 'lib05/libapk_replay.so', 'sync-inputs')}
    info_file = work / 'run-info.json'
    if info_file.exists() and json.loads(info_file.read_text())['binaries'] != builds:
        raise ValueError('Measurement binaries differ from those recorded at run start')
    record = dict(schema=1, first_date=min(dates), last_date=max(dates),
                  device=json.loads((work / 'device.json').read_text()), binary_sha256=builds,
                  zstd_version='1.5.7', level=19, bare_zstd_frame_checksum=True,
                  codecs={'zstd': dict(api='ZSTD_decompressStream', workers=1),
                          'sp04': dict(api='apk_replay_restore_stream', version='0.4.0',
                                       workers=4, shared_buffer_mib=32),
                          'sp05': dict(api='apk_replay_restore_stream', version='0.5.0',
                                       workers=4, shared_buffer_mib=40,
                                       threads_argument=0, buffer_argument=0, chunk_stored=True)},
                  measured_rounds=6, warmup_rounds=1, cpu_window_ms=20,
                  verified_outputs=sum(len(a['trials']) for a in apps),
                  formal_outputs=sum(bool(r['round']) for a in apps for r in a['trials']),
                  applications=apps)
    archive = work / 'three-way-cpu-slices.json.gz'
    tmp = archive.with_suffix('.partial')
    with tmp.open('wb') as binary, gzip.GzipFile(filename='', fileobj=binary, mode='wb', mtime=0) as gz:
        with io.TextIOWrapper(gz, encoding='utf-8') as out:
            json.dump(dict(schema=1, units='nanoseconds', fields=['tid','cpu','start','duration'],
                           apps=traces), out, separators=(',',':'))
    tmp.replace(archive)
    save(work / 'three-way.json', record)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('manifest', type=Path)
    parser.add_argument('work', type=Path)
    parser.add_argument('--serial')
    parser.add_argument('--processor', type=Path)
    parser.add_argument('--collect-only', action='store_true',
                        help='assemble previously completed samples without connecting to a device')
    args = parser.parse_args()
    work = args.work.resolve()
    work.mkdir(parents=True, exist_ok=True)
    entries = selected_apps(json.loads(args.manifest.read_text()))
    ids = [entry['id'] for entry in entries]
    if (not ids or len(ids) != len(set(ids))
            or not all(re.fullmatch(r'[a-zA-Z0-9_-]+', name) for name in ids)):
        parser.error('manifest requires distinct sample identifiers')
    if args.collect_only:
        collect(work, entries)
        return
    if not args.serial or not args.processor:
        parser.error('on-device measurement requires --serial and --processor')
    if not shutil.which(str(args.processor)):
        parser.error('Perfetto trace_processor_shell was not found or is not executable')
    phone = Phone(args.serial)

    def log(message):
        line = time.strftime('%H:%M:%S') + '  ' + message
        print(line, flush=True)
        with (work/'progress.log').open('a') as handle:
            print(line, file=handle)

    remote_file = work/'remote.txt'
    if remote_file.exists():
        remote = remote_file.read_text().strip()
    else:
        remote = phone.shell('mktemp','-d','/data/local/tmp/storepack-three-way.XXXXXXXX')
        remote_file.write_text(remote+'\n')
    if not re.fullmatch(r'/data/local/tmp/storepack-three-way\.[a-zA-Z0-9]+', remote):
        raise ValueError(remote)
    phone.shell('mkdir','-p',remote+'/lib04',remote+'/lib05')
    for item in ['bench','sync-inputs','lib04/libapk_replay.so','lib05/libapk_replay.so']:
        phone.push_verified(work/item, remote+'/'+item, digest(work/item))
    for name in ['run-three-way.sh','resource-trace.pbtxt']:
        phone.push(HERE/name,remote+'/'+name)
    phone.shell('chmod','755',remote+'/bench',remote+'/sync-inputs')
    device = {k:phone.shell('getprop',p) for k,p in [('model','ro.product.marketname'),('android','ro.build.version.release'),('soc','ro.soc.model'),('abi','ro.product.cpu.abi')]}
    device_file = work / 'device.json'
    if device_file.exists() and json.loads(device_file.read_text()) != device:
        raise RuntimeError('The device differs from earlier runs in this work directory')
    save(device_file, device)
    run_info = dict(serial=args.serial, binaries={p: digest(work/p) for p in
                    ['bench','lib04/libapk_replay.so','lib05/libapk_replay.so','sync-inputs']})
    info_file = work / 'run-info.json'
    if info_file.exists() and json.loads(info_file.read_text()) != run_info:
        raise RuntimeError('A resumed run requires the original device and decoder binaries')
    save(info_file, run_info)
    log(f"0/{len(entries)}  {device['model']} · Android {device['android']}  三种方案，冷/热各六轮，正式 {36*len(entries)} 次")
    for num, entry in enumerate(entries,1):
        folder = work/entry['id']
        folder.mkdir(exist_ok=True)
        name = f"[{num:02d}/{len(entries)} {entry['name']}]"
        def progress(message):
            log(f'{name} {message}')
        progress('核对签名原包与三份分发文件，准备真机输入')
        local = {key:args.manifest.resolve().parent / entry[key] for key in ('source',*METHODS)}
        hashes = {key:digest(path) for key,path in local.items()}
        for key, value in hashes.items():
            if entry.get(key+'_sha256', value) != value:
                raise ValueError(f'{name} {key} digest differs from the manifest')
        if (folder/'results.json').exists():
            previous = json.loads((folder/'results.json').read_text())
            validate([previous])
            if (previous['input_sha256'] != hashes or previous['package'] != entry['package']
                    or previous.get('headline', True) != entry.get('headline', True)):
                raise ValueError(f'{name} inputs or cohort changed since the saved run')
            log(f"{num}/{len(entries)}  {entry['name']}  读取已核验的整组结果")
            continue
        app = {key:entry[key] for key in ('id','name','package','version')}
        app['headline'] = entry.get('headline', True)
        app['original_bytes'] = local['source'].stat().st_size
        with local['sp05'].open('rb') as wire:
            app['format'] = wire.read(8).decode('ascii')
        if (app['format'] not in ('APKRPL04','APKRPL05')
                or any(entry.get(k,app[k]) != app[k] for k in ('original_bytes','format'))):
            raise ValueError(f'{name} archive format or original byte count differs from the manifest')
        app.update({key+'_bytes':local[key].stat().st_size for key in METHODS})
        app['input_sha256'] = hashes
        directory=remote+'/'+entry['id']
        phone.shell('mkdir','-p',directory)
        plan=schedule(num)
        (folder/'plan.tsv').write_text(''.join(f'{r} {p} {c} {m}\n' for r,p,c,m in plan))
        phone.push(folder/'plan.tsv',directory+'/plan.tsv')
        for method in METHODS:
            phone.push_verified(local[method], directory+'/'+method+'.wire', hashes[method])
        paths=phone.shell('pm','path',entry['package'],check=False).splitlines()
        ref=next((x[8:] for x in paths if x.startswith('package:') and x.endswith('/base.apk')),None)
        if ref and phone.shell('sha256sum',ref).split()[0]==hashes['source']:
            app['reference']='installed base APK'
        else:
            ref=directory+'/reference.apk'
            phone.push_verified(local['source'], ref, hashes['source'])
            app['reference']='preserved signed base APK'
        for attempt in range(1,4):
            trace='/data/misc/perfetto-traces/'+remote.rsplit('/',1)[1]+'-'+entry['id']+f'-{attempt}.pftrace'
            command=['sh',remote+'/run-three-way.sh',remote,directory,ref,str(app['original_bytes']),trace]
            stage = '真机采样'
            try:
                rows,states = watch(phone,command,plan,app,progress,folder/f'phone-{attempt}.log')
                stage = 'CPU 跟踪核验'
                phone.pull(trace,folder/'sched.pftrace')
                formal=[row for row in rows if row['round']>0]
                slices=sched_slices(args.processor,folder/'sched.pftrace',formal)
                trace_rows=[]
                for row,segments in zip(formal,slices):
                    duration=row['boot_end_ns']-row['boot_start_ns']
                    require(abs(duration-1e6*row['restore_ms']) <= 30000+2*row['max_boundary_read_ns'],
                            'Perfetto and wall-time clock spans differ')
                    require(any(tid==row['pid'] and start==0 for tid,_,start,_ in segments) and
                            any(tid==row['pid'] and start+n==duration for tid,_,start,n in segments),
                            f"Missing scheduler interval at a decoder boundary, pid={row['pid']}")
                    metrics=occupancy(segments,duration)
                    if row['codec']=='zstd':
                        require(metrics['threads_observed']==1, 'Direct Zstd used multiple threads')
                    else:
                        require(0<metrics['max_simultaneous_cpus']<=5, 'Invalid StorePack CPU occupancy')
                    row.update(metrics)
                    trace_rows.append(dict(round=row['round'],cache=row['cache'],codec=row['codec'],duration_ns=duration,slices=segments))
                with gzip.open(folder/'slices.json.gz','wt') as handle:
                    json.dump(trace_rows,handle,separators=(',',':'))
                app.update(thermal=states,attempt=attempt,trials=rows)
                save(folder/'results.json',app)
                phone.shell('rm','-f',trace)
                break
            except (ValueError, subprocess.SubprocessError, RuntimeError) as exc:
                if 'TraceConfig is empty' in str(exc):
                    stage = 'Perfetto 启动（尚未还原 APK）'
                progress(f'{stage}失败，已记录第 {attempt} 次的诊断信息：{exc}')
                phone.shell('rm','-f',directory+'/out.apk',trace)
                if attempt==3:
                    raise
                time.sleep(2)
        files=['plan.tsv','sp04.wire','sp05.wire','zstd.wire']
        if app['reference']!='installed base APK':
            files.append('reference.apk')
        phone.shell('rm',*[directory+'/'+item for item in files])
        phone.shell('rmdir',directory)
        log(f"完成 {num}/{len(entries)}  {entry['name']}  36 次正式还原，缓存、输出及调度跟踪已核验")
    phone.shell('rm',*[remote+'/'+item for item in ['bench','sync-inputs','run-three-way.sh','resource-trace.pbtxt','lib04/libapk_replay.so','lib05/libapk_replay.so']])
    phone.shell('rmdir',remote+'/lib04',remote+'/lib05',remote)
    collect(work, entries)
    log(f'真机测量完成 {len(entries)}/{len(entries)}，逐轮数据及 CPU 调度区间已汇总。')


if __name__=='__main__':
    main()
