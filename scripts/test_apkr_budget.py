"""Regression tests for the standalone APKR scheduler model."""
from itertools import product
from pathlib import Path
import struct
import tempfile
import unittest

from apkr_budget import (Frame, MIB, analyze, budget_mib, file_bounds, grouped_bounds, read_archive,
                         stream_bounds, zstd_window)


class BudgetTests(unittest.TestCase):
    def compressor(self):
        try:
            from compression import zstd
            return lambda data: zstd.compress(data, options={zstd.CompressionParameter.checksum_flag: 1})
        except ImportError:
            try:
                from zstandard import ZstdCompressor
            except ImportError:
                self.skipTest("record parsing needs Python 3.14 or zstandard")
            return ZstdCompressor(write_checksum=True).compress

    def test_o4_reserves_a_single_index_and_whole_slots(self):
        compress = self.compressor()
        with tempfile.TemporaryDirectory() as folder:
            folder = Path(folder)
            path, index = folder / 'full.apkr', folder / 'index.apkr'

            def archive(offsets, records=4, cost=25*MIB, suffix=b''):
                table = struct.pack('<II4Q', 4, records, *offsets)
                table += struct.pack('<6I', 1, 15, 2, cost, 0, 0) * 4
                data = compress(table) + suffix
                return struct.pack('<8sQBI', b'ZZJZZH01', 20, 73, len(data)) + data

            for positions, flags in [([5, 10, 15, 20], 4 | (1 << 31)), ([10, 5, 15, 0], 4)]:
                index.write_bytes(archive(positions, flags))
                path.write_bytes(index.read_bytes() + bytes(8))
                for source in [path, index]:
                    row, = analyze(source, 4)
                    self.assertEqual(row['api'], 'file')
                    self.assertEqual(row['grouped_records'], 4)
                    self.assertEqual(row['minimum_budget_mib'], 46)
                    self.assertEqual(row['worker_budget_mib'], 178)
                    self.assertEqual(row['queue_budget_mib'], 178)
                    self.assertEqual(next(analyze(source, 1))['worker_budget_mib'], 46)
                    self.assertEqual(next(analyze(source, 8))['max_parallel_frames'], 4)
            path.write_bytes(archive([0, 5, 10, 15], cost=MIB) + bytes(8))
            self.assertEqual(next(analyze(path, 2))['worker_budget_mib'], 90)
            self.assertEqual(next(analyze(path, 2))['minimum_budget_mib'], 46)
            good = archive([10, 5, 15, 0])
            for bad in [good[:-1], good + b'x', good + bytes(9),
                        archive([0, 1, 2, 2]) + bytes(8),
                        archive([5, 10, 15, 21], 4 | (1 << 31)) + bytes(8),
                        archive([0, 1, 2, 3], cost=25*MIB+1) + bytes(8),
                        archive([0, 1, 2, 3], suffix=compress(b'extra')) + bytes(8)]:
                path.write_bytes(bad)
                with self.assertRaises(ValueError):
                    read_archive(path)

    def test_grouped_decoder_and_record_reservations(self):
        records = tuple(Frame(2, n) for n in (7, 9, 12, 3))
        group = Frame(8, 33, records=records)
        # Stream waits at frame boundaries, file writes can overlap.
        stream, file = grouped_bounds([group, group], 2, 4)
        self.assertEqual(file, (33 + 12 + 12, 33 + 12 + 12 + 9, 2))
        self.assertEqual(stream, (33 + 9 + 12, 33 + 9 + 12 + 3, 2))
        self.assertEqual(grouped_bounds([group], 1, 2), ((45, 45, 1), (45, 45, 1)))

    def test_grouped_archive_uses_inner_headers_and_rejects_nesting(self):
        compress = self.compressor()

        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "grouped.apkr"
            for mode in (0, 68, 71, 72):
                body = struct.pack('<BII', mode, 3, 3) + b'abc'
                payload = compress(body)
                path.write_bytes(struct.pack('<8sQBQQQ', b'ZZJZZH01', 3, 72, 3, len(body),
                                             len(payload)) + payload)
                if mode:
                    with self.assertRaises(ValueError):
                        read_archive(path)
                else:
                    file, stream = analyze(path, 4)
                    self.assertEqual(file['grouped_records'], 1)
                    self.assertEqual(stream['minimum_budget_mib'], 25)

    def test_structured_phases_and_streamed_barrier(self):
        compress = self.compressor()
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "mixed.apkr"
            predicted = struct.pack('<BIIIII', 70, 4*MIB, 9*MIB, 1, 11*MIB, MIB) + b'x'
            stored = struct.pack('<BIII', 69, 10*MIB, 7*MIB, 1) + b'x'
            body = (struct.pack('<BIIII', 0, 3, 3, 0, 0) + b'abc') * 6
            frame = compress(body)
            stream = struct.pack('<BQQQ', 71, 18, len(body), len(frame)) + frame
            header = b'ZZJZZH01' + struct.pack('<Q', 14*MIB + 18)
            path.write_bytes(header + predicted + stream + stored)
            a, b, c = read_archive(path)
            self.assertEqual(a.peak, 21*MIB)
            self.assertEqual(b.peak, MIB + len(body))
            self.assertTrue(b.streamed)
            self.assertEqual(b.records, (Frame(3, 3),) * 6)
            self.assertEqual(c.peak, 17*MIB + 512*1024)
            self.assertEqual(stream_bounds([a, b, c], 4, 8)[2], 1)
            file, stream_row = analyze(path, 4)
            self.assertEqual(file['streamed_records'], 6)
            self.assertEqual(file['grouped_records'], 0)
            self.assertEqual(stream_row['max_parallel_frames'], 4)
            self.assertEqual(file['worker_budget_mib'], 40)
            too_wide = b'\x28\xb5\x2f\xfd\x84\x70' + struct.pack('<I', 60*MIB)
            for invalid in (struct.pack('<BQQQ', 71, 18, 60*MIB, len(too_wide)) + too_wide,
                            predicted[:17] + struct.pack('<I', 10*MIB) + b'x'):
                path.write_bytes(header + invalid + stored)
                with self.assertRaises(ValueError):
                    read_archive(path)

    def test_o2_records_keep_their_own_limits_and_header_rules(self):
        compress = self.compressor()
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / 'o2.apkr'

            def write(body, n):
                frame = compress(body)
                path.write_bytes(struct.pack('<8sQBQQQ', b'ZZJZZH01', n, 71, n, len(body),
                                             len(frame)) + frame)

            # A 70 record can require too much work space even when both
            # the predicted length and the output fit the outer O2 limits.
            for mode, n, plain, corr in [(70, 6*MIB, 12*MIB, 1), (69, 1, 1, 0),
                                        (0, 1, 0, 1), (72, 1, 0, 0)]:
                write(struct.pack('<BIIII', mode, n, 1, plain, corr) + b'x', n)
                with self.assertRaises(ValueError):
                    read_archive(path)
            write((struct.pack('<BIIII', 70, 5*MIB, 1, 9*MIB, 1) + b'x') * 5, 25*MIB)
            file, stream = analyze(path, 4)
            self.assertEqual((file['worker_budget_mib'], stream['worker_budget_mib']), (60, 60))
            self.assertEqual((file['queue_budget_mib'], stream['queue_budget_mib']), (74, 60))
            self.assertEqual(file['minimum_budget_mib'], 25)

    def test_stream_matches_exhaustive_out_of_order_completion(self):
        frames = [Frame(n, n + extra) for n, extra in
                  [(8, 12), (1, 3), (4, 7), (6, 6), (5, 11), (2, 4), (3, 16), (6, 5)]]
        for workers in range(2, 6):
            slots = 2 * workers
            active = queued = 0
            # Frame 0 is synchronous. Enumerate each possible ordered queue
            # and every subset of intermediate outputs still waiting to write.
            for end in range(1, len(frames)):
                for start in range(max(1, end - slots + 1), end + 1):
                    packets = frames[start:end + 1]
                    for finished in product((True, False), repeat=len(packets)):
                        if finished[0] or finished[-1]:
                            continue
                        total = sum(p.output if done else p.peak
                                    for p, done in zip(packets, finished))
                        queued = max(queued, total)
                        if finished.count(False) <= workers:
                            active = max(active, total)
            self.assertEqual(stream_bounds(frames, workers, slots), (active, queued, workers))

    def test_stored_barriers_and_file_reservations(self):
        frames = [Frame(2, 10), Frame(5, 6), Frame(100, 67, True),
                  Frame(1, 7), Frame(3, 5), Frame(2, 4)]
        self.assertEqual(stream_bounds(frames, 2, 4), (14, 16, 2))
        self.assertEqual(file_bounds(frames, 2, 4), (77, 90, 2))
        self.assertEqual(file_bounds(frames[2:3], 4, 8), (0, 0, 1))
        self.assertEqual(stream_bounds(frames, 1, 2), (0, 0, 1))
        self.assertEqual(budget_mib(0), 25)
        self.assertEqual(budget_mib(25 * MIB + 1), 26)

    def test_stored_frame_windows(self):
        magic = b'\x28\xb5\x2f\xfd'
        self.assertEqual(zstd_window(magic + b'\x64\x00\x00', 256), 256)
        self.assertEqual(zstd_window(magic + b'\x84\x69' + struct.pack('<I', 32 * MIB),
                                     32 * MIB), 9 * MIB)
        with self.assertRaises(ValueError):
            zstd_window(magic + b'\x84\x90' + struct.pack('<I', 32 * MIB), 32 * MIB)

    def test_regular_packets_use_positioned_file_io_and_ordered_stream_io(self):
        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / 'sample.apkr'
            # Only metadata is read. The two ordinary frames can run in parallel
            # on a file, while the first frame of a stream is synchronous.
            packet = struct.pack('<BIII', 1, 8 * MIB, 15 * MIB, 1) + b'x'
            wire = b'ZZJZZH01' + struct.pack('<Q', 16 * MIB) + 2 * packet
            path.write_bytes(wire)
            file, stream = analyze(path, 4)
            self.assertEqual(stream['worker_budget_mib'], 25)
            self.assertEqual(file['worker_budget_mib'], 46)
            for broken in (wire[:-1], wire + b'x', wire[:16] + bytes([255]) + wire[17:],
                           b'BADMAGIC' + wire[8:], b'zzjzzh01' + wire[8:]):
                path.write_bytes(broken)
                with self.assertRaises(ValueError):
                    list(analyze(path, 4))


if __name__ == '__main__':
    unittest.main()
