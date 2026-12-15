import io.github.zzjzzj1.storepack.StorePack;

import java.io.*;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.charset.StandardCharsets;
import java.util.Arrays;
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
        expect(NullPointerException.class, () -> sp.restore(null, new ByteArrayOutputStream()));
        expect(NullPointerException.class, () -> sp.restoreFile(null, new File("out")));
        for (String name : new String[]{"regular", "stored"}) {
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
            stream(single, wire, apk, name.equals("stored"));
            stream(sp, wire, apk, name.equals("stored"));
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
        if (args.length > 0 && args[0].equals("--large")) largeOutput(sp);
        String[] after = new File(".").list();
        Arrays.sort(before);
        Arrays.sort(after);
        check(Arrays.equals(before, after), "leaked output or temporary files");
        System.out.println("StorePack SDK tests passed");
    }
}
