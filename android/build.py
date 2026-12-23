#!/usr/bin/env python3
"""Build a universal Java AAR with one self-contained JNI library per ARM ABI."""
import argparse
import hashlib
import io
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
from typing import NamedTuple
import zipfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
MAIN = HERE / 'src/main'
LIB = 'libstorepack_jni.so'
sys.path.insert(0, str(ROOT / 'scripts'))
from package import collect_licenses


class Toolchain(NamedTuple):
    rust: str
    clang: str
    elf_class: int
    machine: int


# Rust and the NDK use different target triples for ARMv7.
ABIS = {
    'arm64-v8a': Toolchain('aarch64-linux-android', 'aarch64-linux-android24-clang', 2, 183),
    'armeabi-v7a': Toolchain('armv7-linux-androideabi', 'armv7a-linux-androideabi24-clang', 1, 40),
}


def ndk_bin(ndk=None):
    home = ndk or os.environ.get('ANDROID_NDK_HOME') or os.environ.get('ANDROID_NDK_ROOT')
    if not home:
        sdk = os.environ.get('ANDROID_HOME') or os.environ.get('ANDROID_SDK_ROOT')
        if not sdk:
            raise SystemExit('Set ANDROID_NDK_HOME or pass --ndk /path/to/ndk.')
        versions = [p for p in (Path(sdk) / 'ndk').glob('*') if p.name.replace('.', '').isdigit()]
        if not versions:
            raise SystemExit('No Android NDK found. Set ANDROID_NDK_HOME.')
        home = max(versions, key=lambda v: tuple(map(int, v.name.split('.'))))
    bins = sorted(Path(home).resolve().glob('toolchains/llvm/prebuilt/*/bin'))
    for directory in bins:
        if all((directory / t.clang).is_file() for t in ABIS.values()):
            return directory
    raise SystemExit(f'Missing arm64 or ARMv7 NDK clang driver under {home}')


def build_native(tools, destination, abi):
    target = ABIS[abi]
    cc = tools / target.clang
    env = dict(os.environ)
    triple = target.rust.replace('-', '_')
    env[f'CC_{triple}'] = str(cc)
    env[f'AR_{triple}'] = str(tools / 'llvm-ar')
    env[f'CARGO_TARGET_{triple.upper()}_LINKER'] = str(cc)
    # The bundled decoder must not import hooks from a host app's libzstd.
    flags = f'CFLAGS_{triple}'
    env[flags] = env.get(flags, '') + ' -DZSTD_TRACE=0 -fvisibility=hidden'
    cargo_dir = ROOT / 'target/android-sdk'
    subprocess.run(['cargo', 'rustc', '--release', '--locked', '--lib', '--features', 'android-sdk',
                    '--target', target.rust, '--target-dir', cargo_dir, '--crate-type', 'staticlib'],
                   cwd=ROOT, env=env, check=True)
    archive = cargo_dir / target.rust / 'release/libapk_replay.a'
    subprocess.run([cc, '-std=c11', '-O3', '-Wall', '-Wextra', '-Werror', '-fvisibility=hidden',
                    '-shared', '-fPIC', '-fuse-ld=lld', '-I', ROOT / 'include',
                    '-Wl,--version-script=' + str(MAIN / 'c/exports.map'),
                    '-Wl,--exclude-libs,ALL', '-Wl,-soname,' + LIB,
                    '-Wl,--gc-sections,-z,defs,-z,max-page-size=16384,-z,common-page-size=16384',
                    MAIN / 'c/storepack_jni.c', archive, '-ldl', '-lm', '-llog', '-o', destination],
                   check=True)
    subprocess.run([tools / 'llvm-strip', '--strip-unneeded', destination], check=True)
    verify_native(tools, destination, abi)


def verify_native(tools, so, abi):
    def output(tool, *options):
        return subprocess.check_output([tools / tool, *options, so], text=True)

    target = ABIS[abi]
    with so.open('rb') as stream:
        header = stream.read(20)
    if (header[:4] != b'\x7fELF' or header[4:6] != bytes([target.elf_class, 1])
            or int.from_bytes(header[18:20], 'little') != target.machine):
        raise RuntimeError(f'Wrong ELF class or CPU for {abi}')
    exports = output('llvm-nm', '-D', '--defined-only')
    if [line.split()[-1] for line in exports.splitlines() if line.strip()] != ['JNI_OnLoad']:
        raise RuntimeError('Unexpected JNI exports: ' + exports)
    if re.search(r'\b(?:ZSTD|ZDICT|FSE|HUF|XXH|Brotli|libsais)\w*', output('llvm-nm', '-D')):
        raise RuntimeError('A native codec symbol can bind to the host process')
    dynamic = output('llvm-readelf', '-d')
    deps = set(re.findall(r'NEEDED.*?\[([^]]+)\]', dynamic))
    if not deps or deps - {'libc.so', 'libdl.so', 'libm.so', 'liblog.so'}:
        raise RuntimeError('Unexpected dynamic dependencies: ' + str(deps))
    segments = [line.split() for line in output('llvm-readelf', '-lW').splitlines()
                if line.strip().startswith('LOAD ')]
    if not segments or any(int(row[-1], 16) < 16384 for row in segments):
        raise RuntimeError('Native library is not 16 KiB aligned')
    print(f'{abi}: JNI_OnLoad only, no host codec imports, 16 KiB alignment,', ', '.join(sorted(deps)))


def archive(files):
    # Stable order and timestamps even when the checkout or source mtimes differ.
    buffer = io.BytesIO()
    with zipfile.ZipFile(buffer, 'w') as out:
        for name, data in sorted(files.items()):
            entry = zipfile.ZipInfo(name)
            entry.external_attr = 0o100644 << 16
            out.writestr(entry, data, compress_type=zipfile.ZIP_DEFLATED)
    return buffer.getvalue()


def build(out_dir, ndk=None):
    with tempfile.TemporaryDirectory() as temp:
        work = Path(temp)
        tools = ndk_bin(ndk)
        files = {}
        texts = {}
        for abi, target in ABIS.items():
            so = work / 'jni' / abi / LIB
            so.parent.mkdir(parents=True)
            build_native(tools, so, abi)
            files[f'jni/{abi}/{LIB}'] = so.read_bytes()
            notices = work / ('licenses-' + abi)
            version = collect_licenses(target.rust, notices)
            # Both ABIs share most dependencies. Keep unique notices from both.
            for path in sorted(notices.rglob('*')):
                if path.is_file() and path.suffix != '.html':
                    texts.setdefault(path.read_bytes(), set()).add(path.relative_to(notices).as_posix())
        classes = work / 'classes'
        classes.mkdir()
        subprocess.run(['javac', '-encoding', 'UTF-8', '--release', '8', '-Xlint:all', '-Werror',
                        '-d', classes, *sorted((MAIN / 'java').rglob('*.java'))], check=True)
        jar = {file.relative_to(classes).as_posix(): file.read_bytes()
               for file in classes.rglob('*.class')}
        notice = bytearray((ROOT / 'LICENSE').read_bytes())
        for data, names in texts.items():
            notice.extend(('\n\n' + '\n'.join(sorted(names)) + '\n\n').encode() + data)
        jar['META-INF/storepack/NOTICE.txt'] = bytes(notice)
        files.update({
            'AndroidManifest.xml': (MAIN / 'AndroidManifest.xml').read_bytes(),
            'classes.jar': archive(jar),
            'proguard.txt': (HERE / 'consumer-rules.pro').read_bytes(),
            'R.txt': b'',
            'META-INF/storepack/Rust-COPYRIGHT-library.html':
                (notices / 'Rust-COPYRIGHT-library.html').read_bytes(),
        })
        out_dir.mkdir(parents=True, exist_ok=True)
        path = out_dir / f'storepack-android-{version}.aar'
        data = archive(files)
        path.write_bytes(data)
        # Bundle the SDK in the demo so it can be opened without the Rust checkout.
        demo_libs = HERE / 'demo/libs'
        demo_libs.mkdir(parents=True, exist_ok=True)
        if path.resolve() != (demo_libs / path.name).resolve():
            (demo_libs / path.name).write_bytes(data)
        (demo_libs / 'storepack.version').write_text(version + '\n', encoding='ascii')
        digest = hashlib.sha256(data).hexdigest()
        path.with_suffix('.aar.sha256').write_text(f'{digest}  {path.name}\n', encoding='ascii')
        print(f'{path} ({len(data):,} bytes, {len(ABIS)} ABIs)\nSHA256 {digest}')
        return path


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--ndk', type=Path, help='NDK root, defaults to ANDROID_NDK_HOME')
    parser.add_argument('--out-dir', type=Path, default=ROOT / 'dist/android')
    args = parser.parse_args()
    build(args.out_dir, args.ndk)
