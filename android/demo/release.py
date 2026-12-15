#!/usr/bin/env python3
"""Build an optimized demo APK. Sign locally with an isolated demo-only key."""
import hashlib
import os
from pathlib import Path
import secrets
import subprocess
import zipfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
OUT = ROOT / 'dist/android' if (ROOT / 'Cargo.toml').is_file() else HERE / 'build/dist'


def main():
    os.umask(0o077)
    sdk = Path(os.environ.get('ANDROID_HOME') or os.environ['ANDROID_SDK_ROOT'])
    tools = sdk / 'build-tools/37.0.0'
    version = (HERE / 'libs/storepack.version').read_text(encoding='ascii').strip()
    aar = HERE / 'libs' / f'storepack-android-{version}.aar'
    if not aar.is_file():
        raise SystemExit('Build the SDK first with python3 android/build.py')
    gradle = os.environ.get('GRADLE_CMD') or HERE / 'gradlew'
    subprocess.run([gradle, '--max-workers=6', '-Dorg.gradle.jvmargs=-Xmx2g',
                    '--console=plain', 'assembleRelease'], cwd=HERE, check=True)
    unsigned, = (HERE / 'build/outputs/apk/release').glob('*-unsigned.apk')
    with zipfile.ZipFile(aar) as sdk_aar, zipfile.ZipFile(unsigned) as apk:
        for abi in ('arm64-v8a', 'armeabi-v7a'):
            lib = f'{abi}/libstorepack_jni.so'
            if sdk_aar.read('jni/' + lib) != apk.read('lib/' + lib):
                raise RuntimeError(f'Unexpected StorePack .so for {abi} in the demo APK')
            if not any(name.startswith(f'lib/{abi}/libzstd-jni-') for name in apk.namelist()):
                raise RuntimeError(f'Missing Android zstd-jni for {abi}')
    if not (HERE / 'build/outputs/mapping/release/mapping.txt').stat().st_size:
        raise RuntimeError('R8 mapping not found')
    # Keep test signing credentials outside both the source tree and the distribution.
    keys = Path.home() / '.android/storepack-demo'
    keys.mkdir(mode=0o700, parents=True, exist_ok=True)
    keystore = keys / 'demo.p12'
    secret = keys / 'password'
    if not keystore.exists() and not secret.exists():
        with secret.open('x') as fp:
            fp.write(secrets.token_hex(24))
    env = {**os.environ, 'SP_DEMO_PASS': secret.read_text().strip()}
    if not keystore.exists():
        subprocess.run(['keytool', '-genkeypair', '-storetype', 'PKCS12', '-keystore', keystore,
                        '-storepass:env', 'SP_DEMO_PASS', '-alias', 'storepack-demo',
                        '-keyalg', 'RSA', '-keysize', '3072', '-validity', '10000',
                        '-dname', 'CN=StorePack Android Demo'], env=env, check=True)
    OUT.mkdir(parents=True, exist_ok=True)
    target = OUT / f'storepack-demo-{version}-release.apk'
    subprocess.run([tools / 'apksigner', 'sign', '--ks', keystore, '--ks-key-alias', 'storepack-demo',
                    '--ks-pass', 'env:SP_DEMO_PASS', '--v4-signing-enabled', 'false',
                    '--out', target, unsigned], env=env, check=True)
    subprocess.run([tools / 'apksigner', 'verify', '--verbose', target], check=True)
    subprocess.run([tools / 'zipalign', '-c', '-P', '16', '4', target], check=True)
    info = subprocess.check_output([tools / 'aapt', 'dump', 'badging', target], text=True)
    if 'application-debuggable' in info:
        raise RuntimeError('Build is debuggable')
    digest = hashlib.sha256(target.read_bytes()).hexdigest()
    target.with_suffix('.apk.sha256').write_text(f'{digest}  {target.name}\n', encoding='ascii')
    print(f'{target} ({target.stat().st_size:,} bytes)\nSHA256 {digest}')


if __name__ == '__main__':
    main()
