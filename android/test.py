#!/usr/bin/env python3
"""Run Java integration tests on a Mac/Linux JVM or an R8-optimized AAR on ART."""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import zipfile

from build import ABIS, HERE, ROOT, MAIN, LIB, archive
from smoke import make_fixture, pack_structured, pack_grouped


def run(*args, cwd=ROOT, **kwargs):
    subprocess.run(args, cwd=cwd, check=True, **kwargs)


def fixtures(work):
    run('cargo', 'build', '--release', '--locked', '--bin', 'storepack-apk')
    pack_structured(ROOT / 'target/release/storepack-apk', work / 'o2.apk', work / 'o2.apkr')
    # Give the DEX a tail beyond the 12 MiB whole-entry limit. The middle
    # download part must be a real mode 71 frame with several records.
    with zipfile.ZipFile(work / 'o2.apk') as src:
        dex = bytearray(src.read('classes.dex'))
    dex.extend(bytes(13 << 20))
    dex[32:36] = len(dex).to_bytes(4, 'little')
    with zipfile.ZipFile(work / 'o2-large.apk', 'x') as dst:
        dst.writestr(zipfile.ZipInfo('classes.dex'), dex)
    run(ROOT / 'target/release/storepack-apk', 'pack', work / 'o2-large.apk',
        work / 'o2-large.apkr', '-O2', '--level', '3', '--threads', '2')
    pack_grouped(ROOT / 'target/release/storepack-apk', work / 'o3.apk', work / 'o3.apkr')
    binary = ROOT / 'target/release/storepack-apk'
    run(binary, 'pack', work / 'o3.apk', work / 'o4.apkr', '-O4',
        '--quality', '4', '--group-mib', '1', '--threads', '2', '--reorder', 'always')
    parts = work / 'o4-parts'
    run(binary, 'split', work / 'o4.apkr', parts, '--parts', 'auto')
    plan = json.loads((parts / 'manifest.json').read_text())
    if plan['version'] != 2 or plan['groupCount'] < 2:
        raise RuntimeError('Expected multiple O4 groups')
    (parts / plan['index']).replace(work / 'o4-index.apkr')
    for i, part in enumerate(plan['parts']):
        (parts / part['file']).replace(work / f'o4-group-{i}.apkr')
    for name in ('regular', 'stored'):
        apk, wire = work / f'{name}.apk', work / f'{name}.apkr'
        make_fixture(apk)
        if name == 'stored':
            with zipfile.ZipFile(apk, 'a') as z:
                block = bytes(range(256)) * 4096
                z.writestr('assets/regular', block * 2)
                z.writestr('assets/large', block * 9)
        run(ROOT / 'target/release/storepack-apk', 'pack', apk, wire, '--level', '3', '--threads', '2')
        with wire.open('rb') as f:
            if f.read(8) != b'ZZJZZH01':
                raise RuntimeError('Unexpected StorePack magic')
    # Use the CLI's actual parts and APK ranges on both the JVM and ART.
    for name in ('stored', 'o2', 'o2-large', 'o3'):
        parts = work / f'{name}-parts'
        run(ROOT / 'target/release/storepack-apk', 'split', work / f'{name}.apkr', parts,
            '--parts', 'auto' if name == 'o3' else '3')
        manifest = json.loads((parts / 'manifest.json').read_text())
        if manifest['partCount'] != 3:
            raise RuntimeError('Expected three independently restorable fixtures')
        with (work / f'{name}.ranges').open('w', encoding='ascii') as out:
            for i, part in enumerate(manifest['parts']):
                (parts / part['file']).rename(work / f'{name}-part-{i}.apkr')
                print(part['apkOffset'], part['apkLength'], file=out)
    with (work / 'o2-large-part-1.apkr').open('rb') as f:
        f.seek(16)
        if f.read(1) != bytes([71]):
            raise RuntimeError('Expected an O2 large-entry frame')


def javac(work, *args):
    out = work / 'java'
    out.mkdir()
    run('javac', '--release', '8', '-Xlint:all', '-Werror', '-encoding', 'UTF-8', '-d', out,
        *args, HERE / 'tests/StorePackTest.java')
    return out


def host(work, large):
    classes = javac(work, *sorted((MAIN / 'java').rglob('*.java')))
    run('cargo', 'rustc', '--release', '--locked', '--features', 'android-sdk', '--lib',
        '--target-dir', ROOT / 'target/android-sdk', '--crate-type', 'staticlib')
    settings = subprocess.check_output(['java', '-XshowSettings:properties', '-version'],
                                       stderr=subprocess.STDOUT, text=True)
    includes = Path(re.search(r'java.home = (.+)', settings)[1]) / 'include'
    mac = sys.platform == 'darwin'
    link = (['-dynamiclib', '-Wl,-dead_strip,-exported_symbol,_JNI_OnLoad'] if mac else
            ['-shared', '-Wl,--gc-sections,--exclude-libs,ALL',
             '-Wl,--version-script=' + str(MAIN / 'c/exports.map')])
    lib = work / ('libstorepack_jni.dylib' if mac else LIB)
    run('cc', '-std=c11', '-D_POSIX_C_SOURCE=200809L', '-Wall', '-Wextra', '-Werror',
        '-fPIC', '-I', ROOT / 'include', '-I', includes, '-I', includes / sys.platform,
        *link, MAIN / 'c/storepack_jni.c', ROOT / 'target/android-sdk/release/libapk_replay.a',
        '-lpthread', '-ldl', '-lm', '-o', lib)
    run('java', '-Xcheck:jni', '-Xmx128m', '-Djava.library.path=' + str(work),
        '-cp', classes, 'StorePackTest', *(['--large'] if large else []),
        cwd=work, timeout=900 if large else 90)


def device(work, aar, serial, abi, large):
    sdk = Path(os.environ.get('ANDROID_HOME') or os.environ['ANDROID_SDK_ROOT'])
    adb = [sdk / 'platform-tools/adb', '-s', serial]
    supported = subprocess.check_output([*adb, 'shell', 'getprop', 'ro.product.cpu.abilist'],
                                        text=True).strip().split(',')
    if not abi:
        abi = next((name for name in supported if name in ABIS), None)
    if not abi or abi not in supported:
        raise RuntimeError(f'No matching ARM ABI on {serial}. Device reports {supported}')
    process = '/system/bin/app_process64' if ABIS[abi].elf_class == 2 else '/system/bin/app_process32'
    print(f'Running {abi} tests on {serial} via {process}', flush=True)
    tools = max((p for p in (sdk / 'build-tools').iterdir() if (p / 'lib/d8.jar').is_file()),
                key=lambda p: tuple(map(int, re.findall(r'\d+', p.name))))
    api = max((sdk / 'platforms').glob('android-[0-9]*/android.jar'),
              key=lambda p: int(re.search(r'\d+', p.parent.name)[0]))
    with zipfile.ZipFile(aar) as z:
        expected = sorted(f'jni/{name}/{LIB}' for name in ABIS)
        if sorted(f for f in z.namelist() if f.endswith('.so')) != expected:
            raise RuntimeError('Unexpected native libraries')
        (work / LIB).write_bytes(z.read(f'jni/{abi}/{LIB}'))
        (work / 'classes.jar').write_bytes(z.read('classes.jar'))
        rules = z.read('proguard.txt') + b'\n-keep class StorePackTest { public static void main(java.lang.String[]); }\n'
        (work / 'test.pro').write_bytes(rules)
    classes = javac(work, '-classpath', work / 'classes.jar')
    (work / 'test.jar').write_bytes(archive({p.relative_to(classes).as_posix(): p.read_bytes()
                                             for p in classes.rglob('*.class')}))
    run('java', '-cp', tools / 'lib/d8.jar', 'com.android.tools.r8.R8',
        '--release', '--min-api', '24', '--lib', api, '--pg-conf', 'test.pro',
        '--output', 'check.jar', 'classes.jar', 'test.jar', cwd=work)
    remote = subprocess.check_output([*adb, 'shell', 'mktemp -d /data/local/tmp/storepack-test.XXXXXXXX'],
                                     text=True).strip()
    if not re.fullmatch(r'/data/local/tmp/storepack-test\.[A-Za-z0-9]{8}', remote):
        raise RuntimeError('Invalid test directory')
    try:
        fixtures = sorted(p.name for p in work.iterdir()
                          if p.is_file() and p.suffix in ('.apk', '.apkr', '.ranges'))
        run(*adb, 'push', 'check.jar', LIB, *fixtures, remote + '/', cwd=work)
        run(*adb, 'shell', f'cd {remote} && chmod 400 check.jar {LIB} && '
            f'CLASSPATH={remote}/check.jar LD_LIBRARY_PATH={remote} '
            f'{process} -Djava.library.path={remote} /system/bin StorePackTest'
            + (' --large' if large else ''), timeout=900 if large else 180)
    finally:
        # Only remove test data in the unique directory created by this run.
        run(*adb, 'shell', f'cd {remote} && for f in ./*; do '
            f'if test -f "$f"; then rm "$f"; fi; done; rmdir {remote}')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--device', help='adb serial. With --aar tests on a device in place of the host JVM')
    parser.add_argument('--aar', type=Path)
    parser.add_argument('--abi', choices=ABIS, help='Select an ABI supported by the test device')
    parser.add_argument('--large', action='store_true',
                        help='Also verify file and stream output above 2 GiB. Needs 2.5 GiB free.')
    opts = parser.parse_args()
    if bool(opts.device) != bool(opts.aar):
        parser.error('--device and --aar must be supplied together')
    if opts.abi and not opts.device:
        parser.error('--abi requires --device')
    with tempfile.TemporaryDirectory() as temp:
        folder = Path(temp)
        fixtures(folder)
        if opts.device:
            device(folder, opts.aar, opts.device, opts.abi, opts.large)
        else:
            host(folder, opts.large)
