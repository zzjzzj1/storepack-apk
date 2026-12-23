package io.github.zzjzzj1.storepack.demo;

import com.github.luben.zstd.ZstdInputStreamNoFinalizer;
import io.github.zzjzzj1.storepack.StorePack;

import java.io.DataInputStream;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.InterruptedIOException;
import java.io.OutputStream;
import java.io.RandomAccessFile;
import java.nio.ByteBuffer;
import java.nio.charset.StandardCharsets;
import java.util.Arrays;
import java.util.Locale;

/** Runs entirely on one background thread, apart from the decoder's native workers. */
final class Benchmark {
    private static final byte[] APKR_MAGIC = StorePack.APKR_MAGIC.getBytes(StandardCharsets.US_ASCII);
    static final int BLOCK = 128 * 1024;
    static final long MIB = 1L << 20;

    interface Progress {
        void update(String message);
        boolean cancelled();
    }

    static final class Source {
        final String name;
        final File file;
        final long bytes;
        final boolean storePack;
        final boolean o4;

        Source(String name, File file) throws IOException {
            this.name = name;
            this.file = file;
            this.bytes = file.length();
            try (DataInputStream in = new DataInputStream(new FileInputStream(file))) {
                byte[] header = new byte[APKR_MAGIC.length];
                in.readFully(header);
                if (Arrays.equals(header, APKR_MAGIC)) {
                    storePack = true;
                    // The mode follows the 8-byte APK length. The SDK validates the full input.
                    in.readLong();
                    o4 = in.read() == 73;
                } else if (ByteBuffer.wrap(header).getInt() == 0x28b52ffd) {
                    storePack = false;
                    o4 = false;
                } else {
                    throw new IOException("请选择 StorePack 的 .apkr 或标准 .zst 文件");
                }
            }
        }

        String apkName() {
            String stem = name.replaceAll("(?i)\\.(apkr|zst)$", "");
            return stem.toLowerCase(Locale.ROOT).endsWith(".apk") ? stem : stem + ".apk";
        }
    }

    static final class Options {
        int threads = 4;
        int budget; // Zero leaves the per-archive default to the SDK.
        int limitMiB = 4096;
        int rounds = 1;
        boolean stream;
    }

    static final class Result {
        final long[] sp, zstd;
        final long bytes;
        final File output;
        final String name;
        Result(long[] sp, long[] zstd, File output, String name) {
            this.sp = sp;
            this.zstd = zstd;
            this.output = output;
            this.name = name;
            bytes = output.length();
        }

        static double ms(long[] times) {
            long[] ordered = times.clone();
            Arrays.sort(ordered);
            return (ordered[(times.length - 1) / 2] + ordered[times.length / 2]) / 2_000_000.0;
        }
    }

    private final Options options;
    private final StorePack sdk;
    private final Progress progress;
    private final long maxBytes;
    private final File dir;

    Benchmark(Options options, File dir, Progress progress) {
        this.dir = dir;
        this.options = options;
        this.progress = progress;
        maxBytes = options.limitMiB * MIB;
        StorePack.Builder builder = new StorePack.Builder().setThreads(options.threads)
                .setMaxApkBytes(maxBytes);
        if (options.budget != 0) builder.setBufferBudgetMiB(options.budget);
        sdk = builder.build();
    }

    private void checkCancelled() throws InterruptedIOException {
        if (progress.cancelled()) throw new InterruptedIOException("已停止");
    }

    private long runOnce(Source source, File output, String stage) throws IOException {
        checkCancelled();
        progress.update(stage + (source.storePack ? " · StorePack" : " · Zstd JNI"));
        if (output.exists() && !output.delete()) throw new IOException("无法清理上一轮输出");
        long written;
        long start = System.nanoTime();
        if (source.storePack) {
            if (options.stream && source.o4) {
                try (InputStream in = new FileInputStream(source.file)) {
                    written = sdk.restoreToFile(in, output);
                }
            } else if (options.stream) {
                try (InputStream in = new FileInputStream(source.file);
                     OutputStream out = new FileOutputStream(output)) {
                    written = sdk.restore(in, out);
                }
            } else {
                written = sdk.restoreFile(source.file, output);
            }
        } else {
            written = restoreZstd(source.file, output);
        }
        long elapsed = System.nanoTime() - start;
        if (written <= 0 || output.length() != written) throw new IOException("输出长度异常");
        checkCancelled();
        // Keep writeback from one run out of the next timed interval.
        if (options.rounds > 1) {
            try (RandomAccessFile file = new RandomAccessFile(output, "rw")) {
                file.getFD().sync();
            }
        }
        return elapsed;
    }

    private long restoreZstd(File source, File output) throws IOException {
        long total = 0;
        try (InputStream file = new FileInputStream(source);
             ZstdInputStreamNoFinalizer in = new ZstdInputStreamNoFinalizer(file);
             OutputStream out = new FileOutputStream(output)) {
            in.setLongMax(27);
            byte[] buffer = new byte[BLOCK];
            int n;
            while ((n = in.read(buffer, 0, buffer.length)) != -1) {
                if (n > maxBytes - total) throw new IOException("输出超过设置的还原上限");
                out.write(buffer, 0, n);
                total += n;
            }
        }
        return total;
    }

    private void compare(File sp, File zstd) throws IOException {
        String mismatch = "输出不一致，请选择同一 APK 对应的两份压缩包";
        long left = sp.length();
        if (left != zstd.length()) throw new IOException(mismatch);
        try (DataInputStream a = new DataInputStream(new FileInputStream(sp));
             DataInputStream b = new DataInputStream(new FileInputStream(zstd))) {
            byte[] x = new byte[BLOCK], y = new byte[BLOCK];
            while (left != 0) {
                checkCancelled();
                int n = (int)Math.min(left, x.length);
                a.readFully(x, 0, n);
                b.readFully(y, 0, n);
                if (!Arrays.equals(x, y)) throw new IOException(mismatch);
                left -= n;
            }
        }
    }

    Result run(Source sp, Source zstd) throws IOException {
        boolean pair = sp != null && zstd != null;
        int rounds = options.rounds;
        long[] a = sp == null ? null : new long[rounds];
        long[] b = zstd == null ? null : new long[rounds];
        File apk = new File(dir, "storepack.apk");
        File other = new File(dir, "zstd.apk");
        File keep = null;
        try {
            for (int i = 0; i < rounds; i++) {
                String stage = "第 " + (i+1) + " / " + rounds + " 轮";
                boolean reverse = pair && i % 2 != 0;
                long aTime = 0, bTime = 0;
                if (reverse) bTime = runOnce(zstd, other, stage);
                if (sp != null) aTime = runOnce(sp, apk, stage);
                if (!reverse && zstd != null) bTime = runOnce(zstd, other, stage);
                if (pair) {
                    progress.update(stage + " · 逐字节校验");
                    compare(apk, other);
                }
                if (a != null) a[i] = aTime;
                if (b != null) b[i] = bTime;
            }
            checkCancelled();
            keep = sp == null ? other : apk;
            return new Result(a, b, keep, (sp == null ? zstd : sp).apkName());
        } finally {
            if (apk != keep) apk.delete();
            if (other != keep) other.delete();
        }
    }
}
