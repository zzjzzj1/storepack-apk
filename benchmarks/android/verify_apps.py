"""Check the pinned Android cases using local files. No device or network is needed."""
import argparse
import csv
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import tempfile

HERE = Path(__file__).resolve().parent


def equal(left, right):
    # Reused temporary names must not hit a metadata-based comparison cache.
    with left.open("rb") as a, right.open("rb") as b:
        while True:
            block = a.read(1 << 20)
            if block != b.read(1 << 20):
                return False
            if not block:
                return True


def check_file(path, case, key):
    h = hashlib.sha256()
    with path.open("rb") as handle:
        if key in ("o1", "o2", "o3", "o4"):
            magic = handle.read(8)
            if magic != b"ZZJZZH01":
                raise ValueError(f"Unexpected StorePack magic: {path}")
            h.update(magic)
        for block in iter(lambda: handle.read(1 << 20), b""):
            h.update(block)
    if path.stat().st_size != int(case[key + "_bytes"]) or h.hexdigest() != case[key + "_sha256"]:
        raise ValueError(f"Input differs from the recorded {case['version']} case: {path}")


def restore(tool, source, dest, size, threads, stream, budget=None):
    cmd = [tool, "restore", "/dev/stdin" if stream else source, dest,
           "--threads", str(threads), "--max-bytes", str(size)]
    if budget is not None:
        cmd.extend(["--buffer-mib", str(budget)])
    if not stream:
        subprocess.run(cmd, check=True, stdout=subprocess.DEVNULL)
        return
    # A real pipe exercises sequential input, including O4 positioned file output.
    with source.open("rb") as reader, subprocess.Popen(
            cmd, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL) as child:
        with child.stdin:
            shutil.copyfileobj(reader, child.stdin, 128 << 10)
        if child.wait():
            raise subprocess.CalledProcessError(child.returncode, cmd)


def verify(case, args):
    directory = args.data / case["package"]
    apk = directory / "base.apk"
    check_file(apk, case, "apk")
    with tempfile.TemporaryDirectory(prefix="storepack-verify-") as tmp:
        restored = Path(tmp) / "restored.apk"
        if args.repack:
            wire = Path(tmp) / "new.apkr"
            if args.mode == "o4":
                pack = json.loads((HERE / "o4.json").read_text())["pack"]
                options = ["--quality", str(pack["quality"]), "--group-mib", str(pack["group_mib"]),
                           "--reorder", pack["reorder"], "--threads", str(pack["threads"])]
            elif args.mode == "o3":
                options = ["--level", "22", "--frame-mib", "128"]
            else:
                options = ["--level", "19", "--chunk-stored", "true"]
            subprocess.run([args.binary, "pack", apk, wire, "-" + args.mode.upper(), *options],
                           check=True, stdout=subprocess.DEVNULL)
        else:
            wire = (args.apkr_dir or args.data) / case["package"] / "store.apkr"
        check_file(wire, case, args.mode)
        for stream in (False, True):
            restore(args.binary, wire, restored, case["apk_bytes"], args.threads, stream,
                    args.buffer_mib)
            if not equal(apk, restored):
                raise ValueError(f"{apk}: output mismatch, stream={stream}")
            restored.unlink()
        if args.check_zstd:
            # Zstd skips symlinks by default. Check and decode the same resolved file.
            direct = (directory / "base.apk.zst").resolve(strict=True)
            check_file(direct, case, "zstd")
            subprocess.run(["zstd", "-q", "-d", direct, "-o", restored], check=True)
            if not equal(apk, restored):
                raise ValueError(f"{apk}: Zstd output mismatch")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("data", type=Path, help="Directory containing <package>/base.apk and store.apkr")
    parser.add_argument("--binary", type=Path, default=HERE.parents[1] / "target/release/storepack-apk")
    parser.add_argument("--threads", type=int, default=4)
    parser.add_argument("--variant", choices=("original", "stored"), default="original")
    parser.add_argument("--mode", choices=("o1", "o2", "o3", "o4"), default="o2")
    parser.add_argument("--buffer-mib", type=int)
    parser.add_argument("--package", action="append", help="Restrict to a package name, repeatable")
    source = parser.add_mutually_exclusive_group()
    source.add_argument("--repack", action="store_true",
                        help="Repack with the selected benchmark settings and check the APKR")
    source.add_argument("--apkr-dir", type=Path, help="Separate <package>/store.apkr directory")
    parser.add_argument("--check-zstd", action="store_true", help="Also check <package>/base.apk.zst")
    args = parser.parse_args()
    args.binary = args.binary.resolve(strict=True)
    source_file = HERE / "cases.csv"
    with source_file.open(encoding="utf-8", newline="") as handle:
        cases = [row for row in csv.DictReader(handle) if row["variant"] == args.variant]
    if args.mode == "o4":
        with (HERE / "o4.csv").open(encoding="utf-8", newline="") as handle:
            archives = {r["id"]: r for r in csv.DictReader(handle) if r["variant"] == args.variant}
        for case in cases:
            archive = archives[case["id"]]
            if any(archive[k] != case[k] for k in ("package", "apk_sha256")):
                parser.error("O4 input does not match case " + case["id"])
            case.update(archive)
    if not cases:
        parser.error("No cases found for variant")
    if args.package:
        keep = set(args.package)
        cases = [case for case in cases if case["package"] in keep]
        if len(cases) != len(keep):
            parser.error("Unknown package in --package")
    for i, case in enumerate(cases, 1):
        verify(case, args)
        print(f"[{i:3d}/{len(cases)}] OK {case['package']} {case['version']}", flush=True)


if __name__ == "__main__":
    main()
