"""Package a tested executable with its source and runtime dependency notices."""
import argparse
import json
from pathlib import Path
import posixpath
import re
import shutil
import subprocess
import tarfile
import tempfile

ROOT = Path(__file__).resolve().parents[1]


def collect_licenses(target, destination):
    metadata = json.loads(subprocess.check_output(
        ['cargo', 'metadata', '--locked', '--format-version', '1', '--filter-platform', target],
        cwd=ROOT))
    packages = {item['id']: item for item in metadata['packages']}
    resolve = metadata['resolve']
    nodes = {item['id']: item['deps'] for item in resolve['nodes']}
    seen = set()
    pending = [resolve['root']]
    while pending:
        package = pending.pop()
        if package in seen:
            continue
        seen.add(package)
        pending.extend(dep['pkg'] for dep in nodes[package]
                       if any(kind['kind'] != 'dev' for kind in dep['dep_kinds']))

    destination.mkdir()
    inventory = []
    for package in sorted((packages[key] for key in seen if key != resolve['root']),
                          key=lambda p: (p['name'], p['version'])):
        src = Path(package['manifest_path']).parent
        short = package['name'] + '-' + package['version']
        folder = destination / short
        folder.mkdir()
        files = set(src.glob('LICENSE*')) | set(src.glob('COPYING*')) | set(src.glob('NOTICE*'))
        if package['name'] == 'brotlic-sys':
            shutil.copy2(src / 'brotli' / 'LICENSE', folder / 'Brotli-LICENSE')
        if package['name'] == 'libsais-sys':
            shutil.copy2(src / 'libsais' / 'LICENSE', folder / 'libsais-LICENSE')
        if package['name'] == 'zstd-sys':
            native = src / 'zstd' / 'LICENSE'
            shutil.copy2(native, folder / 'Zstandard-LICENSE')
        for path in sorted(files):
            if path.is_file():
                shutil.copy2(path, folder / path.name)
        if not any(folder.iterdir()):
            raise RuntimeError('Missing dependency license for ' + short)
        inventory.append(f"{short}  {package['license'] or package['license_file']}")

    sysroot = Path(subprocess.check_output(['rustc', '--print', 'sysroot'], text=True).strip())
    rust_docs = sysroot / 'share/doc/rust'
    shutil.copy2(rust_docs / 'COPYRIGHT-library.html', destination / 'Rust-COPYRIGHT-library.html')
    shutil.copytree(rust_docs / 'licenses', destination / 'Rust-licenses')
    if target.endswith('-musl'):
        shutil.copy2(ROOT / 'third-party/musl-COPYRIGHT', destination / 'musl-COPYRIGHT')
    (destination / 'DEPENDENCIES.txt').write_text('\n'.join(inventory) + '\n', encoding='utf-8')
    return packages[resolve['root']]['version']


def copy_documents(contents, version):
    """Resolve source-tree links against the matching release tag in CLI archives."""
    docs = ('LICENSE', 'README.md', 'THIRD-PARTY.md', 'docs/o2.md', 'docs/o3.md', 'docs/o4.md',
            'docs/structured-transforms.md', 'docs/deflate-replay.md')
    repo = 'https://github.com/zzjzzj1/storepack-apk'

    ref = 'preview/o4' if '-preview.' in version else f'v{version}'

    def link(match):
        target = match.group(1)
        if target.startswith(('#', 'https://', 'http://')):
            return match.group(0)
        path, anchor, fragment = target.partition('#')
        section = 'tree' if path.endswith('/') else 'blob'
        path = posixpath.normpath(posixpath.join(posixpath.dirname(name), path))
        if path in docs:
            return match.group(0)
        return f']({repo}/{section}/{ref}/{path}{anchor}{fragment})'

    for name in docs:
        source = ROOT / name
        (contents / name).parent.mkdir(parents=True, exist_ok=True)
        if source.suffix == '.md':
            text = re.sub(r'\]\(([^)\s]+)\)', link, source.read_text(encoding='utf-8'))
            (contents / name).write_text(text, encoding='utf-8')
        else:
            shutil.copy2(source, contents / name)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', type=Path, required=True)
    parser.add_argument('--platform', choices=['linux-x86_64', 'linux-arm64',
                                              'macos-universal', 'android-arm64-v8a'], required=True)
    parser.add_argument('--target', required=True, help='Rust target for the dependency inventory')
    parser.add_argument('--out-dir', type=Path, default=Path('dist'))
    args = parser.parse_args()
    args.out_dir.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory() as temp:
        contents = Path(temp)
        version = collect_licenses(args.target, contents / 'licenses')
        shutil.copy2(args.binary, contents / 'storepack-apk')
        (contents / 'storepack-apk').chmod(0o755)
        copy_documents(contents, version)
        outfile = args.out_dir / f'storepack-apk-v{version}-{args.platform}.tar.gz'
        with tarfile.open(outfile, 'w:gz') as archive:
            for path in sorted(contents.iterdir()):
                archive.add(path, arcname=path.name)
        print(outfile)


if __name__ == '__main__':
    main()
