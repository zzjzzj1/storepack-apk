"""Mac file and pipe benchmarks. Invoke with --help for paths and thread counts."""
import argparse
import json
import os
from pathlib import Path
import re
import statistics
import subprocess
import tempfile
import time


def same_bytes(stream, original):
    with original.open("rb") as ref:
        while chunk := stream.read(1 << 20):
            if chunk != ref.read(len(chunk)):
                raise ValueError("reconstructed bytes differ from the original")
        if ref.read(1):
            raise ValueError("incomplete reconstruction")


def file_case(command, output, original, env):
    start = time.perf_counter()
    proc = subprocess.run(["/usr/bin/time", "-l", *command], capture_output=True,
                          text=True, env=env)
    elapsed = time.perf_counter() - start
    if proc.returncode:
        raise RuntimeError(proc.stderr)
    rss = re.search(r"(\d+)\s+maximum resident set size", proc.stderr)
    with output.open("rb") as restored:
        same_bytes(restored, original)
    output.unlink()
    return {"wall_s": elapsed, "rss_bytes": int(rss.group(1))}


def pipe_case(client, wire, original, env):
    # Both client descriptors are kernel pipes. Only the verifier opens the original.
    with wire.open("rb") as source, subprocess.Popen(
        ["cat"], stdin=source, stdout=subprocess.PIPE
    ) as producer:
        with subprocess.Popen([client, "4", str(original.stat().st_size)],
                              stdin=producer.stdout, stdout=subprocess.PIPE,
                              stderr=subprocess.PIPE, env=env) as decoder:
            producer.stdout.close()
            try:
                same_bytes(decoder.stdout, original)
            finally:
                decoder.stdout.close()
            report = decoder.stderr.read()
            if decoder.wait() or producer.wait():
                raise RuntimeError(report.decode())
    result = json.loads(report)
    if result["output"] != original.stat().st_size or result["input"] != wire.stat().st_size:
        raise ValueError("stream accounting mismatch")
    return result


def measure(cases, rounds):
    samples = {name: [] for name, _ in cases}
    for r in range(rounds + 1):
        for i in range(len(cases)):
            name, run = cases[(i + r) % len(cases)]
            row = run()
            if r:
                samples[name].append(row)
    medians = {name: {key: statistics.median(row[key] for row in rows)
                      for key in rows[0]} for name, rows in samples.items()}
    return {"runs": samples, "medians": medians}


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ["original", "direct", "legacy", "packets", "legacy-client",
                 "client", "pipe-client", "scratch"]:
        p.add_argument("--" + name, type=Path, required=True)
    p.add_argument("--threads", type=int, nargs="+", default=[1, 4, 8])
    p.add_argument("--buffer-trial", type=int, nargs=2, action="append", default=[],
                   metavar=("THREADS", "MIB"), help="also measure a different v4 buffer budget")
    p.add_argument("--file-rounds", type=int, default=5)
    p.add_argument("--pipe-rounds", type=int, default=3)
    a = p.parse_args()
    if min(a.file_rounds, a.pipe_rounds, *a.threads) <= 0:
        p.error("rounds and threads must be positive")
    with tempfile.TemporaryDirectory(dir=a.scratch) as tmp:
        root = Path(tmp)
        output = root / "restored.apk"
        unavailable = root / "no-scratch-directory"
        unavailable.touch()
        env = dict(os.environ, TMPDIR=str(root))
        bounded = dict(env, TMPDIR=str(unavailable))
        def file(command, settings):
            return lambda: file_case(command, output, a.original, settings)
        files = [
            ("direct", file(["zstd", "-q", "-d", a.direct, "-o", output], env)),
            ("v3_4", file([a.legacy_client.resolve(), "restore", a.legacy, output,
                           "--threads", "4"], env)),
        ]
        for n in a.threads:
            files.append((f"v4_{n}", file([a.client.resolve(), "restore", a.packets,
                                          output, "--threads", str(n)], bounded)))
        for n, mib in a.buffer_trial:
            files.append((f"v4_{n}_buffer_{mib}", file([a.client.resolve(), "restore",
                          a.packets, output, "--threads", str(n), "--buffer-mib", str(mib)],
                          bounded)))
        pipes = [
            ("v3_4", lambda: pipe_case(a.pipe_client.resolve(), a.legacy, a.original, env)),
            ("v4_4", lambda: pipe_case(a.pipe_client.resolve(), a.packets, a.original, bounded)),
        ]
        report = {"warmups_per_case": 1, "file_rounds": a.file_rounds,
                  "pipe_rounds": a.pipe_rounds, "v4_scratch_directory_unavailable": True,
                  "verified_every_output": True, "files": measure(files, a.file_rounds),
                  "pipes": measure(pipes, a.pipe_rounds)}
        print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
