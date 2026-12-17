#!/usr/bin/env python3
"""Estimate StorePack packet scheduling budgets without decoding the APK.

An admission bound describes the reservations tracked by the scheduler. It
does not predict RSS, wall time, or how many cores the OS will actually run.
See src/packet.rs, src/stored.rs and src/file_restore.rs for the matching rules.
"""
import argparse
import csv
from dataclasses import dataclass
from pathlib import Path
import struct
import sys

MAGIC = b'ZZJZZH01'
MIB = 1 << 20
MIN_MIB = 25
STORED = 68
STRUCTURED = 69
PREDICTED = 70
STREAMED = 71
TABLE_BYTES = 512 << 10
IO_BYTES = 2 * (128 << 10)


@dataclass(frozen=True)
class Frame:
    output: int
    peak: int
    stored: bool = False
    streamed: bool = False


def read_exact(src, n):
    data = src.read(n)
    if len(data) != n:
        raise ValueError("truncated packet header")
    return data


def zstd_window(prefix, size):
    # Zstd single-segment frames use their content size as the window.
    if len(prefix) < 6 or prefix[:4] != b'\x28\xb5\x2f\xfd':
        raise ValueError("invalid STORED frame magic")
    flags = prefix[4]
    if (flags & 0x0f) != 4:
        raise ValueError("invalid STORED frame flags")
    single = bool(flags & 32)
    length = (int(single), 2, 4, 8)[flags >> 6]
    offset = 5 if single else 6
    if not length or len(prefix) < offset + length:
        raise ValueError("missing STORED content size")
    declared = int.from_bytes(prefix[offset:offset + length], 'little')
    if declared + (256 if length == 2 else 0) != size:
        raise ValueError("STORED content size mismatch")
    base = 1 << (10 + (prefix[5] >> 3))
    window = size if single else base + (base >> 3) * (prefix[5] & 7)
    if window > 128 * MIB:
        raise ValueError("unsupported STORED window")
    return window


def read_archive(path):
    """Read scheduling metadata only. This is not an integrity check."""
    frames = []
    with path.open("rb") as src:
        end = src.seek(0, 2)
        src.seek(0)
        magic, left = struct.unpack('<8sQ', read_exact(src, 16))
        if magic != MAGIC:
            raise ValueError("invalid StorePack archive magic")
        while left:
            mode = read_exact(src, 1)[0]
            scratch = 0
            if mode == STREAMED:
                size, plan, compressed = struct.unpack('<QQQ', read_exact(src, 24))
                if plan == 0:
                    raise ValueError("empty structured stream")
            elif mode == STORED:
                size, compressed = struct.unpack('<QQ', read_exact(src, 16))
                plan = size
            else:
                size, plan, compressed = struct.unpack('<III', read_exact(src, 12))
                columns = (1 <= mode <= 63 and ((mode - 1) & 3) < 3
                           and (((mode - 1) >> 2) & 3) < 3 and plan >= 24)
                plain = mode in (0, 64, 65, 66, 67) and size == plan
                if mode == STRUCTURED:
                    scratch = TABLE_BYTES
                if mode == PREDICTED:
                    expanded, corrections = struct.unpack('<II', read_exact(src, 8))
                    if expanded > 12 * MIB or not 0 < corrections <= plan:
                        raise ValueError("invalid predicted fragment")
                size_limit = (12 if mode == STRUCTURED else 8) * MIB
                if (not (columns or plain or mode in (STRUCTURED, PREDICTED))
                        or not 0 < plan <= 16 * MIB or size > size_limit):
                    raise ValueError("invalid packet encoding or lengths")
            n = plan if mode in (STRUCTURED, PREDICTED, STREAMED) else min(size, plan)
            bound = n + (n >> 8) + (max(0, (128 << 10) - n) >> 11)
            following = src.tell() + compressed
            if not 0 < size <= left or not 0 < compressed <= bound or following > end:
                raise ValueError("invalid or truncated packet")
            if mode == STORED:
                peak = IO_BYTES + zstd_window(read_exact(src, min(18, compressed)), size)
            elif mode == STREAMED:
                if zstd_window(read_exact(src, min(18, compressed)), plan) > 8 * MIB:
                    raise ValueError("oversized structured window")
                peak = IO_BYTES + (8 + 16) * MIB
            elif mode == PREDICTED:
                peak = max(plan + compressed, plan + expanded + max(corrections, TABLE_BYTES),
                           expanded + corrections + size + TABLE_BYTES)
            else:
                peak = compressed + size if mode == 0 else plan + max(compressed, size + scratch)
            if mode != STORED and peak > MIN_MIB * MIB:
                raise ValueError("oversized packet reservation")
            frames.append(Frame(size, peak, mode == STORED, mode == STREAMED))
            left -= size
            src.seek(following)
        if src.tell() != end:
            raise ValueError("unexpected trailing bytes")
    return frames


def stream_bounds(frames, workers, slots):
    # First packet is synchronous. Each streaming frame drains the queue and
    # runs on its own. A finished packet stays queued until all earlier
    # packets have been written, retaining only its output.
    active = queued = 0
    longest = min(1, len(frames))
    pending = []
    if workers == 1:
        return active, queued, longest
    for frame in frames[1:]:
        if frame.stored or frame.streamed:
            pending.clear()
            continue
        pending.append(frame)
        if len(pending) > slots:
            pending.pop(0)
        longest = max(longest, len(pending))
        queued = max(queued, sum(p.peak for p in pending))
        active = max(active, frame.peak)
        # Consider every possible starting point of the ordered queue.
        # The head is still pending (otherwise it would have been written).
        # The new frame needs full space. Among intermediate packets up to
        # workers-2 may still need their scratch space at the same time.
        for start in range(len(pending) - 1):
            middle = pending[start + 1:-1]
            scratch = sorted((p.peak - p.output for p in middle), reverse=True)
            active = max(active, pending[start].peak + frame.peak
                         + sum(p.output for p in middle) + sum(scratch[:workers - 2]))
    return active, queued, min(workers, longest)


def file_bounds(frames, workers, slots):
    # Positioned I/O releases a reservation immediately on completion. Any
    # previous frames can still be outstanding, even non-consecutive ones.
    costs = sorted((f.peak for f in frames), reverse=True)

    def reserve(count):
        # An oversized STORED frame can always run exclusively.
        return sum(costs[:count]) if min(count, len(costs)) >= 2 else 0

    return reserve(workers), reserve(slots), min(workers, len(frames))


def budget_mib(n):
    return max(MIN_MIB, (n + MIB - 1) // MIB)


def analyze(path, workers):
    if not 1 <= workers <= 16:
        raise ValueError("Android worker count must be between 1 and 16")
    frames = read_archive(path)
    slots = min(2 * workers, 16)
    stream = stream_bounds(frames, workers, slots)
    file = file_bounds(frames, workers, slots)
    for api, (active, queued, parallel) in [('file', file), ('stream', stream)]:
        yield dict(path=str(path), magic=MAGIC.decode("ascii"), api=api, threads=workers,
                   frames=len(frames), stored_frames=sum(f.stored for f in frames),
                   streamed_frames=sum(f.streamed for f in frames),
                   max_parallel_frames=parallel, worker_budget_mib=budget_mib(active),
                   queue_budget_mib=budget_mib(queued))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("paths", nargs='+', type=Path, help="APKR file or directory")
    parser.add_argument("--threads", type=int, default=4, help="workers, 1 to 16 (default 4)")
    parser.add_argument("--csv", action="store_true", help="emit a CSV instead of text")
    args = parser.parse_args()
    writer = None
    for root in args.paths:
        files = sorted(root.rglob('*.apkr')) if root.is_dir() else [root]
        if not files:
            parser.error(f"no APKR files in {root}")
        for path in files:
            try:
                for row in analyze(path, args.threads):
                    if args.csv:
                        if writer is None:
                            writer = csv.DictWriter(sys.stdout, fieldnames=list(row))
                            writer.writeheader()
                        writer.writerow(row)
                    else:
                        print(("{path} {magic} {api:6} | frames={frames} STORED={stored_frames} O2-stream={streamed_frames}"
                               " | up to {max_parallel_frames}/{threads} workers"
                               " | worker budget={worker_budget_mib} MiB"
                               " | full queue={queue_budget_mib} MiB").format(**row))
            except (ValueError, OSError) as err:
                parser.error(f"{path}: {err}")


if __name__ == '__main__':
    main()
