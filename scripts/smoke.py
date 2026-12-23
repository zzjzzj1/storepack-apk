"""Exercise the public CLI with a generated APK-shaped ZIP, suitable for release CI."""
import argparse
import filecmp
import json
from pathlib import Path
import struct
import subprocess
import tempfile
import zipfile


def make_fixture(path):
    # Fixed ZIP metadata makes the same input reusable on another OS or device.
    with zipfile.ZipFile(path, 'x') as archive:
        for name, method, data in [
            ('classes.dex', zipfile.ZIP_DEFLATED,
             b''.join(b'StorePack' + (n % 4093).to_bytes(2, 'little') for n in range(100_000))),
            ('assets/stored.bin', zipfile.ZIP_STORED, bytes(range(256)) * 128),
        ]:
            entry = zipfile.ZipInfo(name, (2020, 1, 1, 0, 0, 0))
            entry.compress_type = method
            archive.writestr(entry, data)
        archive.comment = b'StorePack APK release fixture'


def make_structured_fixture(path):
    """DEX strings and AArch64 branch targets in both ZIP storage methods."""
    count = 8000
    dex = bytearray(112 + count * 4)
    dex[:8] = b'dex\n039\0'
    struct.pack_into('<II', dex, 36, 112, 0x12345678)
    struct.pack_into('<II', dex, 56, count, 112)
    strings = len(dex)
    for i in range(count):
        struct.pack_into('<I', dex, 112 + i * 4, len(dex))
        name = f'Lcom/example/package/Feature{i:06d}{"a" * (i % 29)};'.encode('ascii')
        dex.append(len(name))
        dex.extend(name + b'\0')
    dex.extend(bytes(-len(dex) % 4))
    mapping = len(dex)
    struct.pack_into('<I', dex, 52, mapping)
    dex.extend(struct.pack('<I', 4))
    for record in [(0, 1, 0), (1, count, 112), (0x2002, count, strings), (0x1000, 1, mapping)]:
        dex.extend(struct.pack('<III', *record))
    struct.pack_into('<I', dex, 32, len(dex))

    # One executable ELF section with many calls to a common target.
    words = 65000
    elf = bytearray(192)
    elf[:6] = b'\x7fELF\x02\x01'
    elf[18], elf[40], elf[58], elf[60] = 183, 64, 64, 2
    struct.pack_into('<IQQQQ', elf, 132, 1, 4, 0, 192, words * 4)
    for i in range(words):
        elf.extend(struct.pack('<I', 0x94000000 | (-i & 0x03ffffff)))
    with zipfile.ZipFile(path, 'x') as archive:
        for suffix, method in [('', zipfile.ZIP_STORED), ('2', zipfile.ZIP_DEFLATED)]:
            for name, data in [(f'classes{suffix}.dex', dex),
                               (f'lib/arm64-v8a/libdemo{suffix}.so', elf)]:
                # Use real matches and Huffman blocks in the DEFLATE cases.
                archive.writestr(zipfile.ZipInfo(name), data, compress_type=method, compresslevel=6)


def pack_structured(binary, apk, wire):
    make_structured_fixture(apk)
    packed = subprocess.check_output(
        [binary, 'pack', apk, wire, '-O2', '--level', '3', '--threads', '2'], text=True)
    fields = dict(token.split('=', 1) for token in packed.split() if '=' in token)
    if fields.get('structured_entries') != '4' or fields.get('structured_stored_entries') != '2':
        raise RuntimeError('expected four structured entries, two STORED: ' + packed)


def pack_grouped(binary, apk, wire):
    make_structured_fixture(apk)
    with zipfile.ZipFile(apk, 'a') as z:
        z.writestr('assets/extra', bytes(range(256)) * 8192)
    subprocess.run([binary, 'pack', apk, wire, '-O3', '--frame-mib', '1',
                    '--level', '3', '--threads', '2'], check=True)
    with wire.open('rb') as stream:
        stream.seek(16)
        if stream.read(1) != bytes([72]):
            raise RuntimeError('missing grouped frame')


def check_split(binary, apk, wire, directory, count='3'):
    parts = directory / (wire.stem + '-parts')
    subprocess.run([binary, 'split', wire, parts, '--parts', count], check=True)
    meta = json.loads((parts / 'manifest.json').read_text())
    if (meta['version'], meta['partCount'], len(meta['parts']), meta['apkLength'],
            meta['apkrLength']) != (1, 3, 3, apk.stat().st_size, wire.stat().st_size):
        raise RuntimeError('incorrect split manifest')
    source, offset, frames = 16, 0, 0
    with wire.open('rb') as packed, apk.open('rb') as expected:
        packed.seek(source)
        for i, part in enumerate(meta['parts']):
            if (part['index'], part['sourceOffset'], part['apkOffset']) != (i, source, offset):
                raise RuntimeError('non-contiguous part ranges')
            segment = parts / part['file']
            n = part['sourceLength']
            if (part['frameCount'] <= 0 or part['apkrLength'] != n + 16
                    or segment.stat().st_size != n + 16 or segment.read_bytes()[16:] != packed.read(n)):
                raise RuntimeError('part does not contain the original frames')
            out = parts / f'part-{i}.out'
            subprocess.run([binary, 'restore', segment, out, '--buffer-mib', '25'], check=True)
            if out.stat().st_size != part['apkLength'] or out.read_bytes() != expected.read(part['apkLength']):
                raise RuntimeError('restored part differs from APK range')
            source += n
            offset += part['apkLength']
            frames += part['frameCount']
    if (source, offset, frames) != (meta['apkrLength'], meta['apkLength'], meta['frameCount']):
        raise RuntimeError('part ranges do not cover the full source')


def check_o4(binary, apk, folder):
    wire = folder / 'o4.apkr'
    bad = folder / 'bad.apkr'
    for flag, value in [('--quality', '12'), ('--level', '3'), ('--group-mib', '0'),
                        ('--group-mib', '129'), ('--reorder', 'sometimes')]:
        cmd = [binary, 'pack', apk, bad, '-O4', flag, value]
        if subprocess.run(cmd, capture_output=True).returncode == 0 or bad.exists():
            raise RuntimeError(f'accepted invalid O4 option {flag} {value}')
    subprocess.run([binary, 'pack', apk, wire, '-O4', '--group-mib', '1', '--quality', '4',
                    '--threads', '2', '--reorder', 'auto'], check=True)
    for count in ['auto', '1']:
        parts = folder / f'o4-parts-{count}'
        subprocess.run([binary, 'split', wire, parts, '--parts', count], check=True)
        meta = json.loads((parts / 'manifest.json').read_text())
        data = (parts / meta['index']).read_bytes()
        groups = meta['groupCount']
        if (meta['version'] != 2 or meta['mode'] != 'O4' or meta['indexLength'] != len(data)
                or meta['apkrLength'] != wire.stat().st_size or meta['apkLength'] != apk.stat().st_size
                or meta['partCount'] != (groups if count == 'auto' else 1)
                or len(meta['parts']) != meta['partCount'] or groups < 2):
            raise RuntimeError('incorrect O4 split manifest')
        first = output = 0
        for i, part in enumerate(meta['parts']):
            chunk = (parts / part['file']).read_bytes()
            if (part['index'] != i or part['sourceOffset'] != len(data)
                    or part['sourceLength'] != len(chunk) or part['firstGroup'] != first
                    or part['groupCount'] <= 0 or 'apkOffset' in part):
                raise RuntimeError('wrong O4 group mapping')
            data += chunk
            first += part['groupCount']
            output += part['apkLength']
        if data != wire.read_bytes() or first != groups or output != meta['apkLength']:
            raise RuntimeError('O4 ranges do not cover the archive')
        restored = folder / f'from-parts-{count}.apk'
        subprocess.run([binary, 'restore', parts, restored], check=True)
        if not filecmp.cmp(apk, restored, shallow=False):
            raise RuntimeError('O4 split restore differs from input')
    out = folder / 'o4.apk'
    subprocess.run([binary, 'restore', wire, out, '--buffer-mib', '46'], check=True)
    if not filecmp.cmp(apk, out, shallow=False):
        raise RuntimeError('O4 file restore differs from input')
    corrupt = folder / 'corrupt.apk'
    bad.write_bytes(wire.read_bytes()[:-1])
    if (subprocess.run([binary, 'restore', bad, corrupt], capture_output=True).returncode == 0
            or corrupt.exists()):
        raise RuntimeError('truncated O4 archive produced an output')


def run(binary):
    binary = Path(binary).resolve()
    subprocess.run([binary, '--version'], check=True)
    with tempfile.TemporaryDirectory() as temp:
        apk, wire, out = [Path(temp) / name for name in ('demo.apk', 'demo.apkr', 'out.apk')]
        make_fixture(apk)
        subprocess.run([binary, 'pack', apk, wire, '--level', '3', '--threads', '2'], check=True)
        with wire.open('rb') as stream:
            if stream.read(8) != b'ZZJZZH01':
                raise RuntimeError('unexpected archive format')
        restored = subprocess.run([binary, 'restore', wire, out], text=True,
                                  capture_output=True, check=True)
        if 'threads=4 ' not in restored.stdout:
            raise RuntimeError('expected four default restore workers')
        if not filecmp.cmp(apk, out, shallow=False):
            raise RuntimeError('restored APK differs from input')
        limited = Path(temp) / 'limited.apk'
        command = [binary, 'restore', wire, limited, '--buffer-mib']
        rejected = subprocess.run([*command, '24'], text=True, capture_output=True)
        if rejected.returncode == 0 or '25 MiB' not in rejected.stderr or limited.exists():
            raise RuntimeError('expected a minimum-budget error without creating output')
        subprocess.run([*command, '25'], check=True)
        if not filecmp.cmp(apk, limited, shallow=False):
            raise RuntimeError('restore at minimum budget differs from input')
        for magic in (b'BADMAGIC', b'zzjzzh01', b'ZZJZZH02'):
            unsupported = Path(temp) / 'unsupported.apkr'
            unsupported.write_bytes(magic + wire.read_bytes()[8:])
            rejected_out = Path(temp) / 'unexpected.apk'
            invalid = subprocess.run([binary, 'restore', unsupported, rejected_out],
                                     text=True, capture_output=True)
            if invalid.returncode == 0 or 'magic' not in invalid.stderr or rejected_out.exists():
                raise RuntimeError('accepted an unsupported archive header')
        with zipfile.ZipFile(apk, 'a') as archive:
            with archive.open('assets/large.bin', 'w') as entry:
                block = bytes(range(256)) * 4096
                for _ in range(33):
                    entry.write(block)
        for chunk in ('true', 'false'):
            wire = Path(temp) / f'large-{chunk}.apkr'
            out = Path(temp) / f'restored-{chunk}.apk'
            subprocess.run([binary, 'pack', apk, wire, '--level', '3', '--chunk-stored', chunk],
                           check=True)
            with wire.open('rb') as stream:
                if stream.read(8) != b'ZZJZZH01':
                    raise RuntimeError('unexpected magic for the large STORED entry')
            subprocess.run([binary, 'restore', wire, out, '--threads', '2'], check=True)
            if not filecmp.cmp(apk, out, shallow=False):
                raise RuntimeError(f'STORED round trip failed for --chunk-stored {chunk}')
        apk, wire, out = [Path(temp) / name for name in ('o2.apk', 'o2.apkr', 'o2.out')]
        pack_structured(binary, apk, wire)
        subprocess.run([binary, 'restore', wire, out], check=True)
        if not filecmp.cmp(apk, out, shallow=False):
            raise RuntimeError('structured round trip failed')
        check_split(binary, apk, wire, Path(temp))
        apk, wire, out = [Path(temp) / name for name in ('o3.apk', 'o3.apkr', 'o3.out')]
        pack_grouped(binary, apk, wire)
        subprocess.run([binary, 'restore', wire, out], check=True)
        if not filecmp.cmp(apk, out, shallow=False):
            raise RuntimeError('grouped round trip failed')
        check_split(binary, apk, wire, Path(temp), 'auto')
        check_o4(binary, apk, Path(temp))
        print('O1, O2, O3, O4 and split byte-for-byte round trips passed.')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    action = parser.add_mutually_exclusive_group(required=True)
    action.add_argument('--binary', help='executable to test')
    action.add_argument('--fixture', type=Path, help='write a new fixture for a device test')
    args = parser.parse_args()
    if args.fixture:
        make_fixture(args.fixture)
    else:
        run(args.binary)
