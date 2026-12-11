"""Exercise the public CLI with a generated APK-shaped ZIP, suitable for release CI."""
import argparse
import filecmp
from pathlib import Path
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


def run(binary):
    binary = Path(binary).resolve()
    subprocess.run([binary, '--version'], check=True)
    with tempfile.TemporaryDirectory() as temp:
        apk, wire, out = [Path(temp) / name for name in ('demo.apk', 'demo.apkr', 'out.apk')]
        make_fixture(apk)
        subprocess.run([binary, 'pack', apk, wire, '--level', '3', '--threads', '2'], check=True)
        with wire.open('rb') as stream:
            if stream.read(8) != b'APKRPL04':
                raise RuntimeError('unexpected archive format')
        restored = subprocess.run([binary, 'restore', wire, out], text=True,
                                  capture_output=True, check=True)
        if 'threads=4 ' not in restored.stdout:
            raise RuntimeError('expected four default restore workers')
        if not filecmp.cmp(apk, out, shallow=False):
            raise RuntimeError('restored APK differs from input')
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
                if stream.read(8) != b'APKRPL05':
                    raise RuntimeError('expected a v5 archive for the large STORED entry')
            subprocess.run([binary, 'restore', wire, out, '--threads', '2'], check=True)
            if not filecmp.cmp(apk, out, shallow=False):
                raise RuntimeError(f'STORED round trip failed for --chunk-stored {chunk}')
        print('Byte-for-byte round trip passed.')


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
