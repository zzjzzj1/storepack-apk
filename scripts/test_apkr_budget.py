"""Regression tests for the standalone APKR scheduler model."""
from itertools import product
from pathlib import Path
import struct
import tempfile
import unittest

from apkr_budget import (Frame, MIB, analyze, budget_mib, file_bounds, read_archive,
                         stream_bounds, zstd_window)


class BudgetTests(unittest.TestCase):
    def test_structured_phases_and_streamed_barrier(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "mixed.apkr"
            predicted = struct.pack('<BIIIII', 70, 4*MIB, 9*MIB, 1, 11*MIB, MIB) + b'x'
            stored = struct.pack('<BIII', 69, 10*MIB, 7*MIB, 1) + b'x'
            frame = b'\x28\xb5\x2f\xfd\x84\x68' + struct.pack('<I', 60*MIB)
            stream = struct.pack('<BQQQ', 71, 50*MIB, 60*MIB, len(frame)) + frame
            header = b'ZZJZZH01' + struct.pack('<Q', 64*MIB)
            path.write_bytes(header + predicted + stream + stored)
            a, b, c = read_archive(path)
            self.assertEqual(a.peak, 21*MIB)
            self.assertEqual(b.peak, 24*MIB + 256*1024)
            self.assertTrue(b.streamed)
            self.assertEqual(c.peak, 17*MIB + 512*1024)
            self.assertEqual(stream_bounds([a, b, c], 4, 8)[2], 1)
            for invalid in (stream.replace(b'\x84\x68', b'\x84\x70'),
                            predicted[:17] + struct.pack('<I', 10*MIB) + b'x'):
                path.write_bytes(header + invalid + stored)
                with self.assertRaises(ValueError):
                    read_archive(path)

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
