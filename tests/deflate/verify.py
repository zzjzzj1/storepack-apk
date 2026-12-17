"""Verify original RFC 1951 bytes. Only test data is fetched, no upstream code is run."""
import argparse
import csv
import hashlib
import json
import os
from pathlib import Path
import re
import struct
import subprocess
import tarfile
import tempfile
import zipfile
import zlib

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]


def check(ok, message):
    if not ok:
        raise ValueError(message)


def digest(blob):
    return hashlib.sha256(blob).hexdigest()


def fetch(url, target, offline):
    if target.is_file():
        return
    if offline:
        raise FileNotFoundError(f"Missing cached input: {target}")
    print(f"Fetching {url}", flush=True)
    target.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=target.parent) as tmp:
        partial = Path(tmp) / "download"
        subprocess.run(["curl", "--proto", "=https", "--proto-redir", "=https",
                        "-fsSL", "--retry", "3", "--max-time", "180",
                        "--max-filesize", str(100 << 20), "-o", partial, url], check=True)
        partial.replace(target)


def read_inputs(cases, versions, cache, offline):
    blobs = {}
    for repo, rev in versions.items():
        wanted = {c["source"] for c in cases if c["project"] == repo}
        target = cache / (repo.replace("/", "-") + "-" + rev)
        if repo == "golang/go":
            # TestStreams describes vectors as concatenated hexadecimal strings.
            path, = wanted
            fetch(f"https://raw.githubusercontent.com/{repo}/{rev}/{path}", target, offline)
            text = target.read_text(encoding="utf-8").split("func TestStreams(", 1)[1]
            vectors = text.split("{{", 1)[1].split("}}", 1)[0].split("}, {")
            for case in (c for c in cases if c["project"] == repo):
                idx = case["vector"]
                fields = vectors[int(idx)].split('",', 1)[1].split(",")
                raw = "".join(re.findall(r'"([0-9a-f]+)"', fields[0]))
                check('"fail"' not in fields[1], f"Negative Go case {idx}")
                blobs[repo, path, idx] = bytes.fromhex(raw)
            continue
        fetch(f"https://codeload.github.com/{repo}/tar.gz/{rev}", target, offline)
        # Never extract archive paths. Read only the regular files on our allowlist.
        with tarfile.open(target, "r:gz") as archive:
            for member in archive:
                path = member.name.partition("/")[2]
                if path in wanted:
                    check(member.isfile() and member.size <= 2 << 20, path)
                    blobs[repo, path, ""] = archive.extractfile(member).read()
                    wanted.remove(path)
        check(not wanted, f"Missing files in {repo}: {sorted(wanted)}")
    return blobs


def payload(case, source):
    name = case["entry"]
    check(digest(source) == case["sha256"], f"Source SHA-256 mismatch for {name}")
    if case["source"].endswith(".gz"):
        # The six pinned gzip inputs contain a single member.
        check(source[:3] == b"\x1f\x8b\x08", name)
        flags = source[3]
        pos = 10
        if flags & 4:
            pos += 2 + struct.unpack_from("<H", source, pos)[0]
        for bit in (8, 16):
            if flags & bit:
                pos = source.index(b"\0", pos) + 1
        stream = source[pos + (2 if flags & 2 else 0):-8]
    else:
        stream = source
    n = int(case["raw_bytes"])
    raw, trailing = stream[:n], stream[n:]
    check(len(trailing) == int(case["trailing"]) and digest(raw) == case["raw_sha256"], name)
    decoder = zlib.decompressobj(-15)
    size = int(case["expanded_bytes"])
    plain = decoder.decompress(raw, size + 1)
    check(decoder.eof and not decoder.unused_data and len(plain) == size, name)
    return raw, trailing, zlib.crc32(plain), size


def fixtures(cases, blobs, directory):
    # zipfile.writestr would recompress the plaintext. Preserve every code and
    # padding bit by putting the original raw stream directly after its header.
    body, index = bytearray(), bytearray()
    for case in cases:
        raw, trailing, crc, size = payload(
            case, blobs[case["project"], case["source"], case["vector"]])
        name = case["entry"].encode("ascii")
        offset = len(body)
        header = (20, 0, 8, 0, 33, crc, len(raw), size, len(name), 0)
        body.extend(struct.pack("<IHHHHHIIIHH", 0x04034B50, *header))
        body.extend(name + raw + trailing)
        index.extend(struct.pack("<IHHHHHHIIIHHHHHII", 0x02014B50, 20, *header, 0, 0, 0, 0, offset))
        index.extend(name)

    count = len(cases)
    end = struct.pack("<IHHHHIIH", 0x06054B50, 0, 0, count, count, len(index), len(body), 0)
    zip_bytes = body + index + end
    (directory / "deflate-corpus.zip").write_bytes(zip_bytes)
    with_stored = directory / "deflate-corpus-stored.zip"
    with_stored.write_bytes(zip_bytes)
    with zipfile.ZipFile(with_stored, "a") as archive:
        stored = zipfile.ZipInfo("supplementary/stored-8MiB-plus-one.bin")
        stored.create_system = 3
        archive.writestr(stored, bytes((8 << 20) + 1))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--offline", action="store_true", help="Use cached upstream inputs only")
    parser.add_argument("--cache", type=Path, default=ROOT / "target/deflate-inputs")
    args = parser.parse_args()
    sources = json.loads((HERE / "sources.json").read_text())
    with (HERE / "cases.csv").open(newline="") as f:
        cases = list(csv.DictReader(f))
    check(len(cases) == len({c["entry"] for c in cases}) == 74, "Expected 74 entries")
    check(len({c["raw_sha256"] for c in cases}) == 73, "Expected 73 distinct compressed streams")
    blobs = read_inputs(cases, sources["projects"], args.cache.resolve(), args.offline)
    with tempfile.TemporaryDirectory(prefix="storepack-deflate-") as temp:
        root = Path(temp)
        fixtures(cases, blobs, root)
        for name, expected in sources["zip_sha256"].items():
            check(digest((root / name).read_bytes()) == expected, f"Unexpected layout: {name}")
            with zipfile.ZipFile(root / name) as archive:
                check(archive.testzip() is None, f"ZIP check failed: {name}")
        env = dict(os.environ, STOREPACK_DEFLATE_DIR=str(root))
        if args.offline:
            env["CARGO_NET_OFFLINE"] = "true"
        for test in ("packet_encode::tests::public_deflate_corpus",
                     "deflate::predict::tests::predicted_public_corpus"):
            result = subprocess.run(["cargo", "test", "--release", "--locked", "--lib", test, "--",
                                     "--exact", "--ignored", "--nocapture", "--format", "pretty",
                                     "--color", "never"], cwd=ROOT, env=env, stdout=subprocess.PIPE,
                                    text=True)
            print(result.stdout, end="")
            result.check_returncode()
            # Cargo also exits successfully when a stale filter runs zero tests.
            check("1 passed;" in result.stdout, f"{test} did not run")


if __name__ == "__main__":
    main()
