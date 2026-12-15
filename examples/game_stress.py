"""Append a deterministic ZIP64 stored asset to exercise streaming beyond 2 GiB."""
import argparse
import json
from pathlib import Path
import random
import shutil
import zipfile


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("original", type=Path)
    p.add_argument("output", type=Path)
    args = p.parse_args()
    size = args.original.stat().st_size
    padding = (2 << 30) + (16 << 20) - size
    if padding <= 0:
        p.error("the original already exceeds the target fixture size")
    with args.original.open("rb") as src, args.output.open("xb") as dst:
        shutil.copyfileobj(src, dst, length=1 << 20)
    block = random.Random(20261210).randbytes(65536) * 16
    with zipfile.ZipFile(args.output, "a", allowZip64=True) as z:
        count = len(z.infolist())
        info = zipfile.ZipInfo("assets/__stream_benchmark__/synthetic-resource.bin",
                               (2026, 12, 10, 0, 0, 0))
        info.compress_type = zipfile.ZIP_STORED
        with z.open(info, "w", force_zip64=True) as out:
            left = padding
            while left:
                n = min(left, len(block))
                out.write(block[:n])
                left -= n
    with zipfile.ZipFile(args.output) as z:
        if len(z.infolist()) != count + 1 or z.testzip() is not None:
            raise RuntimeError("ZIP verification failed")
    print(json.dumps({"original_game_bytes": size, "output_bytes": args.output.stat().st_size,
                      "synthetic_asset_bytes": padding, "source_entries": count,
                      "all_zip_crcs_verified": True}, indent=2))


if __name__ == "__main__":
    main()
