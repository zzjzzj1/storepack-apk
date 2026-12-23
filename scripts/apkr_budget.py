#!/usr/bin/env python3
"""Estimate StorePack packet scheduling budgets without decoding the APK.

An admission bound describes the reservations tracked by the scheduler. It
does not predict RSS, wall time, or how many cores the OS will actually run.
See src/packet.rs, src/stored.rs and src/file_restore.rs for the matching rules.
"""
import argparse
import csv
import io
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
GROUPED = 72
O4 = 73
TABLE_BYTES = 512 << 10
IO_BYTES = 2 * (128 << 10)


@dataclass(frozen=True)
class Frame:
    output: int
    peak: int
    stored: bool = False
    streamed: bool = False
    records: tuple = ()
    o4_records: int = 0

    @property
    def grouped(self):
        return bool(self.records) and not self.streamed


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


def record_peak(mode, size, plan, compressed, src):
    # O3 reuses these records without the compressed buffer. Only mode 70
    # carries the two extra fields, for either representation.
    columns = (1 <= mode <= 63 and ((mode - 1) & 3) < 3
               and (((mode - 1) >> 2) & 3) < 3 and plan >= 24)
    plain = mode in (0, 64, 65, 66, 67) and size == plan
    size_limit = (12 if mode == STRUCTURED else 8) * MIB
    if (not (columns or plain or mode in (STRUCTURED, PREDICTED))
            or not 0 < plan <= 16 * MIB or not 0 < size <= size_limit):
        raise ValueError("invalid packet encoding or lengths")
    if mode == PREDICTED:
        expanded, corrections = struct.unpack('<II', read_exact(src, 8))
        if expanded > 12 * MIB or not 0 < corrections <= plan:
            raise ValueError("invalid predicted fragment")
        peak = max(plan + compressed, plan + expanded + max(corrections, TABLE_BYTES),
                   expanded + corrections + size + TABLE_BYTES)
    elif mode == 0:
        peak = compressed + size
    else:
        scratch = TABLE_BYTES if mode == STRUCTURED else 0
        peak = plan + max(compressed, size + scratch)
    if peak > MIN_MIB * MIB:
        raise ValueError("oversized packet reservation")
    return peak


def inner_records(src, size, plan, compressed, streamed):
    # Bound reads to this physical frame, even for a decoder with read-ahead.
    class Payload:
        remaining = compressed

        def read(self, n=-1):
            n = min((128 << 10) if n < 0 else n, self.remaining)
            data = src.read(n)
            self.remaining -= len(data)
            return data

    try:
        from compression.zstd import ZstdFile, ZstdError
        reader = ZstdFile(Payload(), 'rb')
    except ImportError:
        try:
            from zstandard import ZstdDecompressor, ZstdError
        except ImportError as exc:
            raise ValueError('record analysis requires Python 3.14+ or the zstandard module') from exc
        reader = ZstdDecompressor().stream_reader(Payload(), closefd=False)

    records = []
    try:
        with reader, io.BufferedReader(reader) as data:
            while size:
                mode, n, body = struct.unpack('<BII', read_exact(data, 9))
                # O2 uses a fixed 17-byte header. O3 omits the two extra
                # lengths on everything except a predicted record.
                if streamed and mode != PREDICTED:
                    if mode not in (0, STRUCTURED) or read_exact(data, 8) != bytes(8):
                        raise ValueError('invalid O2 record header')
                if streamed and mode == 0:
                    if not n or n != body:
                        raise ValueError('invalid raw O2 record')
                    peak = n
                else:
                    peak = record_peak(mode, n, body, 0, data)
                if streamed and peak > 16 * MIB:
                    raise ValueError('oversized O2 record')
                plan -= (17 if streamed or mode == PREDICTED else 9) + body
                size -= n
                if size < 0 or plan < 0:
                    raise ValueError('record exceeds its frame')
                records.append(Frame(n, peak))
                while body:
                    k = min(body, 128 << 10)
                    read_exact(data, k)
                    body -= k
            if plan or data.read(1):
                raise ValueError('unexpected record plan size')
    except (ZstdError, EOFError) as exc:
        raise ValueError('invalid record Zstd stream') from exc
    return tuple(records)


def o4_table(data):
    """Decode the one checksummed, size-bounded directory, never the Brotli bodies."""
    if (len(data) < 6 or data[:4] != b'\x28\xb5\x2f\xfd' or not data[4] & 4):
        raise ValueError('invalid O4 directory frame')
    flags = data[4]
    single = bool(flags & 32)
    field = (int(single), 2, 4, 8)[flags >> 6]
    at = (5 if single else 6) + (0, 1, 2, 4)[flags & 3]
    if not field or len(data) < at + field:
        raise ValueError('missing O4 directory size')
    size = int.from_bytes(data[at:at + field], 'little') + (256 if field == 2 else 0)
    if not 8 <= size <= 384 << 10 or (not single and data[5] > 9 * 8):
        raise ValueError('invalid O4 directory size or window')
    try:
        from compression.zstd import ZstdDecompressor, ZstdError
    except ImportError:
        try:
            from zstandard import ZstdDecompressor, ZstdError
        except ImportError as exc:
            raise ValueError('O4 analysis requires Python 3.14+ or the zstandard module') from exc
        try:
            table = ZstdDecompressor().decompress(data, allow_extra_data=False)
        except ZstdError as exc:
            raise ValueError('invalid O4 directory') from exc
    else:
        try:
            decoder = ZstdDecompressor()
            table = decoder.decompress(data, max_length=size + 1)
            if not decoder.eof or decoder.unused_data:
                raise ValueError('expected exactly one O4 directory frame')
        except ZstdError as exc:
            raise ValueError('invalid O4 directory') from exc
    if len(table) != size:
        raise ValueError('wrong O4 directory size')
    return table


def o4_groups(src, size, end, standalone):
    n = int.from_bytes(read_exact(src, 4), 'little')
    if not 6 <= n <= 400 << 10:
        raise ValueError('invalid O4 index length')
    table = o4_table(read_exact(src, n))
    groups, flags = struct.unpack_from('<II', table)
    sequential, total = flags >> 31, flags & 0x7fffffff
    entries = groups if sequential else total
    if not (1 <= groups <= 4096 and groups <= total <= min(size, 32768)
            and len(table) == 8 + 8 * entries + 24 * groups):
        raise ValueError('invalid O4 directory dimensions')
    positions = struct.unpack_from(f'<{entries}Q', table, 8)
    if sequential:
        ranges = (0,) + positions
    else:
        ranges = sorted(positions) + [size]
    if ranges[0] != 0 or ranges[-1] != size or any(a >= b for a, b in zip(ranges, ranges[1:])):
        raise ValueError('invalid O4 output offsets')
    lengths = {a: b - a for a, b in zip(ranges, ranges[1:])}
    if not sequential and max(lengths.values()) > 12 * MIB:
        raise ValueError('oversized O4 record')
    frames = []
    offset = src.tell()
    seen = 0
    for count, plan, packed, cost, _, _ in struct.iter_unpack('<6I', table[8 + 8 * entries:]):
        if not (0 < count <= total - seen and count * 10 <= plan <= 192 * MIB
                and 0 < packed <= 192 * MIB and 0 < cost <= MIN_MIB * MIB):
            raise ValueError('invalid O4 group')
        output = (lengths[ranges[len(frames)]] if sequential
                  else sum(lengths[p] for p in positions[seen:seen + count]))
        if not count <= output <= count * 12 * MIB:
            raise ValueError('invalid O4 group output')
        frames.append(Frame(output, 44 * MIB, o4_records=count))
        offset += packed
        seen += count
    if seen != total or (offset != end and not (standalone and end == src.tell())):
        raise ValueError('incomplete or oversized O4 archive')
    return frames


def read_archive(path):
    """Read O4's index, or inspect record headers for the other modes."""
    frames = []
    with path.open("rb") as src:
        end = src.seek(0, 2)
        src.seek(0)
        magic, left = struct.unpack('<8sQ', read_exact(src, 16))
        if magic != MAGIC:
            raise ValueError("invalid StorePack archive magic")
        while left:
            mode = read_exact(src, 1)[0]
            if not frames and mode == O4:
                return o4_groups(src, left, end, path.name == 'index.apkr')
            if frames and frames[0].grouped != (mode == GROUPED):
                raise ValueError("cannot mix grouped and ordinary frames")
            if mode in (STREAMED, GROUPED):
                size, plan, compressed = struct.unpack('<QQQ', read_exact(src, 24))
                if plan == 0:
                    raise ValueError("empty streaming frame")
            elif mode == STORED:
                size, compressed = struct.unpack('<QQ', read_exact(src, 16))
                plan = size
            else:
                size, plan, compressed = struct.unpack('<III', read_exact(src, 12))
                peak = record_peak(mode, size, plan, compressed, src)
            n = plan if mode in (STRUCTURED, PREDICTED, STREAMED, GROUPED) else min(size, plan)
            bound = n + (n >> 8) + (max(0, (128 << 10) - n) >> 11)
            following = src.tell() + compressed
            if not 0 < size <= left or not 0 < compressed <= bound or following > end:
                raise ValueError("invalid or truncated packet")
            records = ()
            if mode == STORED:
                peak = IO_BYTES + zstd_window(read_exact(src, min(18, compressed)), size)
            elif mode in (STREAMED, GROUPED):
                window = zstd_window(read_exact(src, min(18, compressed)), plan)
                if window > (8 if mode == STREAMED else 32) * MIB:
                    raise ValueError("oversized record window")
                src.seek(following - compressed)
                peak = window + MIB
                records = inner_records(src, size, plan, compressed, mode == STREAMED)
            frames.append(Frame(size, peak, mode == STORED, mode == STREAMED, records))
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


def grouped_bounds(frames, workers, slots):
    # The ordered queue empties between frames. The positioned writer can
    # finish older records while the next decoder runs in one reserved slot.
    # Leading record frames are handled first, then the first ordinary
    # packet runs synchronously. Mode 71 drains preceding stream jobs.
    first = next((i for i, f in enumerate(frames) if not f.records), len(frames))
    stream = stream_bounds(frames[first:], workers, slots)
    costs = []
    history = 0
    for frame in frames:
        if not frame.records:
            costs.append(frame.peak)
            continue
        history = max(history, frame.peak)
        active, queued, parallel = stream_bounds(frame.records, workers, slots)
        biggest = max(r.peak for r in frame.records)
        stream = (max(stream[0], frame.peak + max(biggest, active)),
                  max(stream[1], frame.peak + max(biggest, queued)),
                  max(stream[2], parallel))
        costs.extend(r.peak for r in frame.records)
    costs.sort(reverse=True)
    limit = min(len(costs), slots - 1)
    parallel = min(workers, limit)
    file = (history + sum(costs[:parallel]), history + sum(costs[:limit]), parallel)
    if frames[0].grouped:
        return stream, file
    if workers == 1:
        # On a single file worker mode 71 is a serial whole-frame job.
        jobs = [Frame(f.output, 25 * MIB) if f.streamed else f for f in frames]
        return stream, file_bounds(jobs, workers, slots)
    # Once the decoder leaves, the next ordinary frame can fill its slot
    # while earlier records are still writing. Bound both cases.
    if any(not f.records for f in frames):
        file = (max(file[0], sum(costs[:workers])), max(file[1], sum(costs[:slots])),
                max(file[2], min(workers, len(costs))))
    return stream, file


def budget_mib(n):
    return max(MIN_MIB, (n + MIB - 1) // MIB)


def analyze(path, workers):
    if not 1 <= workers <= 16:
        raise ValueError("Android worker count must be between 1 and 16")
    frames = read_archive(path)
    slots = min(2 * workers, 16)
    minimum = MIN_MIB
    if frames and frames[0].o4_records:
        # Each O4 group reserves its entire decoder and record slot.
        # No output queue and no borrowing, even for tiny records.
        parallel = min(workers, len(frames))
        slot = max(f.peak for f in frames)
        minimum = budget_mib(2 * MIB + slot)
        full = budget_mib(2 * MIB + slot * parallel)
        yield dict(path=str(path), magic=MAGIC.decode("ascii"), api='file', threads=workers,
                   frames=len(frames), stored_frames=0, streamed_frames=0,
                   max_parallel_frames=parallel, worker_budget_mib=full, queue_budget_mib=full,
                   streamed_records=0, grouped_records=sum(f.o4_records for f in frames),
                   minimum_budget_mib=minimum)
        return
    if any(f.records for f in frames):
        stream, file = grouped_bounds(frames, workers, slots)
        minimum = budget_mib(max(f.peak + max(r.peak for r in f.records)
                                 for f in frames if f.records))
    else:
        stream = stream_bounds(frames, workers, slots)
        file = file_bounds(frames, workers, slots)
    for api, (active, queued, parallel) in [('file', file), ('stream', stream)]:
        yield dict(path=str(path), magic=MAGIC.decode("ascii"), api=api, threads=workers,
                   frames=len(frames), stored_frames=sum(f.stored for f in frames),
                   streamed_frames=sum(f.streamed for f in frames),
                   max_parallel_frames=parallel, worker_budget_mib=budget_mib(active),
                   queue_budget_mib=budget_mib(queued),
                   streamed_records=sum(len(f.records) for f in frames if f.streamed),
                   grouped_records=sum(len(f.records) for f in frames if f.grouped),
                   minimum_budget_mib=minimum)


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
                               " O2-records={streamed_records} O3/O4-records={grouped_records}"
                               " | minimum={minimum_budget_mib} MiB"
                               " | up to {max_parallel_frames}/{threads} workers"
                               " | worker budget={worker_budget_mib} MiB"
                               " | full queue={queue_budget_mib} MiB").format(**row))
            except (ValueError, OSError) as err:
                parser.error(f"{path}: {err}")


if __name__ == '__main__':
    main()
