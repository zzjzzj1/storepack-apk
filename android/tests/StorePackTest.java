import io.github.zzjzzj1.storepack.StorePack;
import io.github.zzjzzj1.storepack.O4Session;

import java.io.*;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.FutureTask;

/** Runs on the host JVM with CheckJNI and on Android after R8. No app installation required. */
public final class StorePackTest {
    private interface Action { void run() throws Exception; }

    private static void check(boolean condition, String message) {
        if (!condition) throw new AssertionError(message);
    }

    private static <T extends Throwable> T expect(Class<T> type, Action fn) throws Exception {
        try {
            fn.run();
        } catch (Throwable error) {
            if (type.isInstance(error)) return type.cast(error);
            throw new AssertionError("Expected " + type, error);
        }
        throw new AssertionError("Expected " + type);
    }

    private static byte[] bytes(File file) throws IOException {
        byte[] result = new byte[(int) file.length()];
        try (DataInputStream in = new DataInputStream(new FileInputStream(file))) {
            in.readFully(result);
        }
        return result;
    }

    private static void put(File file, byte[] data) throws IOException {
        try (OutputStream out = new FileOutputStream(file)) { out.write(data); }
    }

    private static void stream(StorePack codec, byte[] wire, byte[] apk, boolean multi) throws Exception {
        Thread caller = Thread.currentThread();
        ByteArrayInputStream in = new ByteArrayInputStream(wire) {
            @Override public int read(byte[] dst, int off, int n) {
                check(caller == Thread.currentThread(), "read on worker");
                return super.read(dst, off, Math.min(n, 37));
            }
            @Override public void close() { throw new AssertionError("closed source"); }
        };
        class Compare extends OutputStream {
            int pos;
            @Override public void write(int value) { throw new AssertionError("single-byte write"); }
            @Override public void write(byte[] b, int off, int len) {
                check(caller == Thread.currentThread(), "write on worker");
                if (multi && pos == 0) check(in.available() > 0, "waited for full download");
                for (int i = 0; i < len; ++i) {
                    if (b[off + i] != apk[pos++]) throw new AssertionError("incorrect byte " + pos);
                }
            }
            @Override public void close() { throw new AssertionError("closed target"); }
            @Override public void flush() { throw new AssertionError("flushed target"); }
        }
        Compare out = new Compare();
        check(codec.restore(in, out) == apk.length, "stream count");
        check(out.pos == apk.length && in.available() == 0, "incomplete stream");
        in.reset();
        out.pos = 0;
        check(codec.restoreSegment(in, out) == apk.length, "segment stream count");
        check(out.pos == apk.length && in.available() == 0, "incomplete segment stream");
    }

    private static void segments(String name) throws Exception {
        byte[] apk = bytes(new File(name + ".apk"));
        File target = new File("parts-📦.tmp");
        File ordered = new File("ordered.tmp");
        long[] offsets = new long[3];
        long[] lengths = new long[3];
        StorePack[] clients = new StorePack[3];
        File[] parts = new File[3];
        try (BufferedReader ranges = new BufferedReader(new FileReader(name + ".ranges"));
             OutputStream out = new FileOutputStream(ordered)) {
            for (int i = 0; i < parts.length; i++) {
                String[] fields = ranges.readLine().split(" ");
                offsets[i] = Long.parseLong(fields[0]);
                lengths[i] = Long.parseLong(fields[1]);
                clients[i] = new StorePack.Builder().setThreads(2).setBufferBudgetMiB(25)
                        .setMaxApkBytes(lengths[i]).build();
                parts[i] = new File(name + "-part-" + i + ".apkr");
                try (InputStream in = new FileInputStream(parts[i])) {
                    check(clients[i].restoreSegment(in, out) == lengths[i], "ordered segment");
                }
            }
            check(ranges.readLine() == null, "unexpected range");
        }
        check(Arrays.equals(bytes(ordered), apk) && ordered.delete(), "ordered segment output");
        try (RandomAccessFile file = new RandomAccessFile(target, "rw")) {
            file.setLength(apk.length);
        }
        CountDownLatch start = new CountDownLatch(1);
        List<FutureTask<Long>> tasks = new ArrayList<>();
        for (int i = parts.length - 1; i >= 0; i--) {
            final int index = i;
            FutureTask<Long> job = new FutureTask<>(() -> {
                start.await();
                if (index == 1) {
                    try (InputStream in = new FileInputStream(parts[index])) {
                        return clients[index].restoreSegment(in, target, offsets[index]);
                    }
                }
                return clients[index].restoreFileSegment(parts[index], target, offsets[index]);
            });
            tasks.add(job);
            new Thread(job).start();
        }
        start.countDown();
        for (int i = 0; i < tasks.size(); i++) {
            check(tasks.get(i).get() == lengths[parts.length - 1 - i], "positioned count");
        }
        check(Arrays.equals(bytes(target), apk), "concurrent segment output");

        // A broken middle part may have produced a prefix. Its neighbours
        // must survive, and the retry must replace exactly the failed range.
        byte[] bad = bytes(parts[1]);
        bad[bad.length - 1] ^= 1;
        expect(IOException.class, () -> clients[1].restoreSegment(
                new ByteArrayInputStream(bad), target, offsets[1]));
        check(clients[1].restoreFileSegment(parts[1], target, offsets[1]) == lengths[1], "retry");
        check(Arrays.equals(bytes(target), apk), "retry changed other ranges");
        check(target.delete(), "part file cleanup");
        System.out.println("Split parts: ordered stream, concurrent positioned writes and retry OK (" + name + ")");
    }

    private static void segmentBounds(StorePack sdk, String name) throws Exception {
        File source = new File(name + ".apkr");
        byte[] wire = bytes(source);
        byte[] apk = bytes(new File(name + ".apk"));
        File target = new File("guard.tmp");
        expect(IOException.class, () -> sdk.restoreFileSegment(source, target, 0));
        expect(IOException.class, () -> sdk.restoreSegment(new ByteArrayInputStream(wire), target, 0));
        check(!target.exists(), "created a segment target");
        expect(IOException.class, () -> sdk.restoreFileSegment(source, source, 0));
        check(Arrays.equals(bytes(source), wire), "changed segment input");
        byte[] guards = new byte[apk.length + 32];
        Arrays.fill(guards, (byte) 0x5a);
        put(target, guards);
        expect(IllegalArgumentException.class, () -> sdk.restoreFileSegment(source, target, -1));
        expect(IllegalArgumentException.class, () -> sdk.restoreSegment(
                new ByteArrayInputStream(wire), target, -1));
        for (long off : new long[]{33, 1L << 32, Long.MAX_VALUE}) {
            expect(IOException.class, () -> sdk.restoreFileSegment(source, target, off));
            expect(IOException.class, () -> sdk.restoreSegment(new ByteArrayInputStream(wire), target, off));
        }
        StorePack limited = new StorePack.Builder().setMaxApkBytes(apk.length - 1).build();
        expect(IOException.class, () -> limited.restoreFileSegment(source, target, 16));
        expect(IOException.class, () -> limited.restoreSegment(new ByteArrayInputStream(wire), target, 16));
        IOException original = new IOException("input failure");
        InputStream broken = new InputStream() {
            @Override public int read() throws IOException { throw original; }
        };
        check(expect(IOException.class, () -> sdk.restoreSegment(broken, target, 16)) == original,
                "lost segment input error");
        check(Arrays.equals(bytes(target), guards), "range rejected after writing");
        Thread caller = Thread.currentThread();
        InputStream shortRead = new ByteArrayInputStream(wire) {
            @Override public int read(byte[] b, int off, int len) {
                check(Thread.currentThread() == caller, "segment read on worker");
                return super.read(b, off, Math.min(len, 7));
            }
            @Override public void close() { throw new AssertionError("closed segment input"); }
        };
        check(sdk.restoreSegment(shortRead, target, 16) == apk.length, "segment short reads");
        System.arraycopy(apk, 0, guards, 16, apk.length);
        check(Arrays.equals(bytes(target), guards), "overwrote guard bytes");
        check(sdk.restoreFileSegment(source, target, 16) == apk.length, "segment file rewrite");
        check(Arrays.equals(bytes(target), guards) && target.delete(), "changed destination length");
    }

    private static void failures(StorePack sp, byte[] wire, byte[] apk) throws Exception {
        ByteArrayOutputStream sink = new ByteArrayOutputStream();
        IOException original = new IOException("from application");
        InputStream brokenIn = new InputStream() {
            @Override public int read() throws IOException { throw original; }
        };
        OutputStream brokenOut = new OutputStream() {
            @Override public void write(int value) throws IOException { throw original; }
        };
        check(expect(IOException.class, () -> sp.restore(brokenIn, sink)) == original, "lost read error");
        check(expect(IOException.class, () -> sp.restore(new ByteArrayInputStream(wire), brokenOut))
                == original, "lost write error");
        for (int badCount : new int[]{0, -2, Integer.MAX_VALUE}) {
            InputStream brokenCount = new ByteArrayInputStream(wire) {
                @Override public int read(byte[] b, int off, int n) { return badCount; }
            };
            expect(IOException.class, () -> sp.restore(brokenCount, sink));
        }
        StorePack small = new StorePack.Builder().setMaxApkBytes(apk.length - 1L).build();
        expect(IOException.class, () -> small.restore(new ByteArrayInputStream(wire), sink));
        check(sink.size() == 0, "size checked too late");
        File broken = new File("broken.apkr");
        File target = new File("partial.apk");
        for (String unsupported : new String[]{"BADMAGIC", "zzjzzh01", "ZZJZZH02"}) {
            byte[] bad = wire.clone();
            System.arraycopy(unsupported.getBytes(StandardCharsets.US_ASCII), 0, bad, 0, 8);
            put(broken, bad);
            expect(IOException.class, () -> sp.restore(new ByteArrayInputStream(bad), sink));
            check(sink.size() == 0, "invalid magic wrote stream bytes");
            expect(IOException.class, () -> sp.restoreFile(broken, target));
            check(!target.exists(), "invalid magic published a file");
        }
        byte[] corrupt = wire.clone();
        corrupt[corrupt.length - 1] ^= 1;
        // A narrowing cast of this size to 32 bits would silently accept the original packet.
        byte[] oversized = wire.clone();
        oversized[12] = 1;
        for (byte[] bad : new byte[][]{new byte[0], new byte[16], corrupt, oversized,
                Arrays.copyOf(wire, wire.length - 1), Arrays.copyOf(wire, wire.length + 1)}) {
            put(broken, bad);
            expect(IOException.class, () -> sp.restore(new ByteArrayInputStream(bad), sink));
            sink.reset();
            expect(IOException.class, () -> sp.restoreFile(broken, target));
            check(!target.exists(), "published partial APK");
        }
        check(broken.delete(), "broken fixture cleanup");
    }

    /** Repeat complete packet groups across the signed 32-bit offset boundary. */
    private static void largeOutput(StorePack codec) throws Exception {
        byte[] apk = bytes(new File("stored.apk"));
        byte[] wire = bytes(new File("stored.apkr"));
        int copies = (int) ((1L << 31) / apk.length) + 2;
        long expected = (long) copies * apk.length;
        File input = new File("large.apkr");
        File target = new File("large.apk");
        check(new File(".").getUsableSpace() >= (5L << 29), "need 2.5 GiB free for --large");
        ByteBuffer.wrap(wire).order(ByteOrder.LITTLE_ENDIAN).putLong(8, expected);
        try (OutputStream out = new BufferedOutputStream(new FileOutputStream(input))) {
            out.write(wire, 0, 16);
            for (int i = 0; i < copies; ++i) out.write(wire, 16, wire.length - 16);
        }
        byte[] buffer = new byte[apk.length];
        check(codec.restoreFile(input, target) == expected, "large file count");
        check(target.length() == expected, "large file length");
        // Overwrite the tail with O2, then restore the original O1 group.
        // Compare the entire file below to catch writes at truncated offsets.
        replaceTail(codec, target, new File("o2.apkr"), bytes(new File("o2.apk")), buffer);
        replaceTail(codec, target, new File("o3.apkr"), bytes(new File("o3.apk")), buffer);
        replaceTail(codec, target, new File("stored.apkr"), apk, buffer);
        try (DataInputStream in = new DataInputStream(new FileInputStream(target))) {
            for (int i = 0; i < copies; ++i) {
                in.readFully(buffer);
                check(Arrays.equals(buffer, apk), "large file bytes");
            }
            check(in.read() == -1, "large file EOF");
        }
        check(target.delete(), "large target cleanup");
        System.out.println("File verified byte for byte: " + expected);
        class Compare extends OutputStream {
            int pos, groups;
            @Override public void write(int value) { throw new AssertionError("single-byte write"); }
            @Override public void write(byte[] b, int off, int len) {
                while (len > 0) {
                    int n = Math.min(len, buffer.length - pos);
                    System.arraycopy(b, off, buffer, pos, n);
                    off += n;
                    len -= n;
                    pos += n;
                    if (pos == buffer.length) {
                        check(Arrays.equals(buffer, apk), "large stream bytes");
                        ++groups;
                        pos = 0;
                    }
                }
            }
        }
        Compare out = new Compare();
        try (InputStream in = new FileInputStream(input)) {
            check(codec.restore(in, out) == expected, "large stream count");
        }
        check(out.pos == 0 && out.groups == copies, "large stream length");
        check(input.delete(), "large input cleanup");
        System.out.println("Stream verified byte for byte: " + expected);
    }

    private static void replaceTail(StorePack codec, File target, File segment, byte[] data,
                                    byte[] buffer) throws Exception {
        long offset = target.length() - data.length;
        check(offset > Integer.MAX_VALUE && data.length <= buffer.length, "large segment fixture");
        try (RandomAccessFile file = new RandomAccessFile(target, "rw")) {
            for (int method = 0; method < 2; method++) {
                file.seek(offset);
                file.writeInt(0); // A no-op cannot pass the comparison.
                long written;
                if (method == 0) {
                    written = codec.restoreFileSegment(segment, target, offset);
                } else {
                    try (InputStream in = new FileInputStream(segment)) {
                        written = codec.restoreSegment(in, target, offset);
                    }
                }
                file.seek(offset);
                file.readFully(buffer, 0, data.length);
                check(written == data.length && file.read() == -1, "large segment size");
                for (int i = 0; i < data.length; ++i) {
                    if (buffer[i] != data[i]) throw new AssertionError("large segment offset " + i);
                }
            }
        }
    }

    private static void race(StorePack sp, File wire, byte[] apk) throws Exception {
        File target = new File("concurrent.apk");
        CountDownLatch start = new CountDownLatch(1);
        java.util.concurrent.Callable<Boolean> call = () -> {
            start.await();
            try {
                sp.restoreFile(wire, target);
                return true;
            } catch (IOException collision) {
                return false;
            }
        };
        FutureTask<Boolean> a = new FutureTask<>(call);
        FutureTask<Boolean> b = new FutureTask<>(call);
        new Thread(a).start();
        new Thread(b).start();
        start.countDown();
        check(a.get() != b.get(), "two publishers");
        check(Arrays.equals(bytes(target), apk), "racing output");
        check(target.delete(), "race cleanup");
    }

    private static void o4(StorePack sdk) throws Exception {
        File src = new File("o4.apkr");
        File index = new File("o4-index.apkr");
        byte[] expected = bytes(new File("o3.apk"));
        File dst = new File("o4-target.apk");
        check(sdk.restoreFile(src, dst) == expected.length, "O4 file");
        check(Arrays.equals(expected, bytes(dst)) && dst.delete(), "O4 file bytes");
        byte[] input = bytes(src);
        check(sdk.restoreToFile(new ByteArrayInputStream(input), dst) == expected.length, "O4 download");
        check(Arrays.equals(expected, bytes(dst)) && dst.delete(), "O4 download bytes");
        expect(IOException.class, () -> sdk.restore(new ByteArrayInputStream(input),
                                                     new ByteArrayOutputStream()));
        expect(IOException.class, () -> sdk.restoreToFile(
                new ByteArrayInputStream(input, 0, input.length - 1), dst));
        check(!dst.exists(), "O4 partial published");
        O4Session session = sdk.openFileRestore(index, dst);
        try (O4Session first = session) {
            check(first.getGroupCount() >= 2 && first.getApkBytes() == expected.length, "O4 sizes");
            expect(IOException.class, first::finish);
            expect(IOException.class, () -> first.restoreGroup(0, new ByteArrayInputStream(new byte[0])));
            byte[] group = bytes(new File("o4-group-0.apkr"));
            first.restoreGroup(0, new ByteArrayInputStream(group));
            expect(IOException.class, () -> first.restoreGroup(0, new ByteArrayInputStream(group)));
            first.syncData();
        }
        session.close();
        expect(IOException.class, session::finish);
        try (O4Session resumed = sdk.openFileRestore(index, dst)) {
            check(resumed.reuseGroup(0), "O4 verified prefix");
            List<FutureTask<Long>> work = new ArrayList<>();
            for (int id = resumed.getGroupCount() - 1; id >= 1; id--) {
                final int group = id;
                FutureTask<Long> job = new FutureTask<>(() -> {
                    try (InputStream in = new FileInputStream("o4-group-" + group + ".apkr")) {
                        return resumed.restoreGroup(group, in);
                    }
                });
                new Thread(job).start();
                work.add(job);
            }
            for (FutureTask<Long> task : work) check(task.get() > 0, "O4 worker");
            check(resumed.finish() == expected.length, "O4 complete");
        }
        check(Arrays.equals(expected, bytes(dst)) && dst.delete(), "O4 resumed bytes");

        // A response with several groups is accepted or retried as a whole.
        // The same session can read its directory from the complete archive.
        try (O4Session parts = sdk.openFileRestore(src, dst)) {
            int start = (int) index.length();
            int n = parts.getGroupCount();
            expect(IOException.class, () -> parts.restoreGroups(0, n,
                    new ByteArrayInputStream(input, start, input.length - start - 1)));
            expect(IOException.class, parts::finish);
            check(parts.restoreGroups(0, n, new ByteArrayInputStream(input, start, input.length - start))
                    == expected.length, "O4 multi-group retry");
            check(parts.finish() == expected.length, "O4 multi-group complete");
        }
        check(Arrays.equals(expected, bytes(dst)), "O4 multi-group bytes");
        // Length alone must not allow corrupted cached output to be reused.
        try (RandomAccessFile scratch = new RandomAccessFile(dst, "rw")) {
            scratch.write(expected[0] ^ 1);
        }
        try (O4Session retry = sdk.openFileRestore(index, dst)) {
            int missing = 0;
            for (int id = 0; id < retry.getGroupCount(); id++) {
                if (retry.reuseGroup(id)) continue;
                missing++;
                try (InputStream group = new FileInputStream("o4-group-" + id + ".apkr")) {
                    retry.restoreGroup(id, group);
                }
            }
            check(missing == 1 && retry.finish() == expected.length, "O4 single group repair");
        }
        check(Arrays.equals(expected, bytes(dst)) && dst.delete(), "O4 repaired bytes");
    }

    public static void main(String[] args) throws Exception {
        String[] before = new File(".").list();
        expect(IllegalArgumentException.class, () -> new StorePack.Builder().setThreads(0));
        expect(IllegalArgumentException.class, () -> new StorePack.Builder().setThreads(17));
        check(StorePack.MIN_BUFFER_BUDGET_MIB == 25, "minimum buffer budget");
        for (int budget : new int[]{-1, 0, 1, 24}) {
            expect(IllegalArgumentException.class, () -> new StorePack.Builder().setBufferBudgetMiB(budget));
        }
        expect(IllegalArgumentException.class, () -> new StorePack.Builder().setMaxApkBytes(0));
        StorePack sp = new StorePack();
        o4(sp);
        expect(NullPointerException.class, () -> sp.restore(null, new ByteArrayOutputStream()));
        expect(NullPointerException.class, () -> sp.restoreFile(null, new File("out")));
        for (String name : new String[]{"regular", "stored", "o2", "o2-large", "o3"}) {
            File input = new File(name + ".apkr");
            File target = new File("还原-📦.apk");
            byte[] apk = bytes(new File(name + ".apk"));
            byte[] wire = bytes(input);
            check(StorePack.APKR_MAGIC.equals(new String(wire, 0, 8, StandardCharsets.US_ASCII)),
                    "APKR header differs from SDK");
            check(sp.restoreFile(input, target) == apk.length, "file count");
            expect(IOException.class, () -> sp.restoreFile(input, target));
            expect(IOException.class, () -> sp.restoreFile(input, input));
            check(Arrays.equals(bytes(target), apk) && Arrays.equals(bytes(input), wire), "file bytes");
            check(target.delete(), "target cleanup");
            StorePack.Builder options = new StorePack.Builder()
                    .setThreads(1).setBufferBudgetMiB(25).setMaxApkBytes(apk.length);
            StorePack single = options.build();
            options.setMaxApkBytes(1);
            check(single.restoreFile(input, target) == apk.length, "minimum budget file count");
            check(Arrays.equals(bytes(target), apk), "minimum budget file bytes");
            check(target.delete(), "minimum budget target cleanup");
            boolean multi = name.equals("stored") || name.equals("o2-large") || name.equals("o3");
            stream(single, wire, apk, multi);
            stream(sp, wire, apk, multi);
            expect(IOException.class, () -> options.build().restoreFile(input, target));
            check(!target.exists(), "limit published a file");
            if (name.equals("stored")) {
                // On ARMv7, truncating these bounds would yield 1 byte and 1 MiB.
                StorePack wide = new StorePack.Builder().setMaxApkBytes((1L << 32) + 1)
                        .setBufferBudgetMiB(4097).build();
                check(wide.restoreFile(input, target) == apk.length, "wide file count");
                check(Arrays.equals(bytes(target), apk), "wide file bytes");
                check(target.delete(), "wide target cleanup");
                stream(wide, wire, apk, true);
            }
            failures(sp, wire, apk);
            race(sp, input, apk);
            System.out.println(name + ": file, short reads, ordered stream, errors, concurrent publication OK");
        }
        segmentBounds(sp, "regular");
        segmentBounds(sp, "o2");
        segmentBounds(sp, "o3");
        segments("stored");
        segments("o2");
        segments("o2-large");
        segments("o3");
        if (args.length > 0 && args[0].equals("--large")) largeOutput(sp);
        String[] after = new File(".").list();
        Arrays.sort(before);
        Arrays.sort(after);
        check(Arrays.equals(before, after), "leaked output or temporary files");
        System.out.println("StorePack SDK tests passed");
    }
}
