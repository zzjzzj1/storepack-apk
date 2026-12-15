package io.github.zzjzzj1.storepack;

import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;
import java.util.Objects;

/**
 * Synchronous, immutable StorePack APKR decoder. Call on a background
 * thread. Concurrent calls have independent worker pools and buffer budgets.
 */
public final class StorePack {
    /** Eight ASCII bytes at the start of every supported APKR file. */
    public static final String APKR_MAGIC = "ZZJZZH01";

    /** Minimum budget that can accommodate any regular APKR packet. */
    public static final int MIN_BUFFER_BUDGET_MIB = 25;

    private final int threads;
    private final long bufferBudgetBytes;
    private final long maxApkBytes;

    /** Uses 4 workers, a 40 MiB packet budget and a 4 GiB limit (4 GiB minus one byte on ARMv7). */
    public StorePack() {
        this(new Builder());
    }

    private StorePack(Builder builder) {
        threads = builder.threads;
        bufferBudgetBytes = (long) builder.bufferBudgetMiB << 20;
        maxApkBytes = builder.maxApkBytes;
    }

    /**
     * Restores a complete local APKR file using positioned I/O. The parent
     * directory must exist. Publishes the APK only on success, without
     * overwriting an existing file. Does not delete the input or force fsync.
     *
     * @return number of APK bytes written
     * @throws IOException if the APKR, the configured limits or file I/O prevent restoration
     */
    public long restoreFile(File source, File target) throws IOException {
        byte[] input = path(Objects.requireNonNull(source, "source"));
        byte[] output = path(Objects.requireNonNull(target, "target"));
        return NativeBridge.restoreFile(input, output, maxApkBytes, threads, bufferBudgetBytes);
    }

    /**
     * Reads exactly one APKR, through EOF, and writes APK bytes in order.
     * Both streams are borrowed, invoked only on the calling thread and
     * never closed or flushed by the SDK. Discard all output on failure.
     *
     * @return number of APK bytes written
     * @throws IOException on stream, format or resource limit errors
     */
    public long restore(InputStream source, OutputStream target) throws IOException {
        Objects.requireNonNull(source, "source");
        Objects.requireNonNull(target, "target");
        return NativeBridge.restore(source, target, maxApkBytes, threads, bufferBudgetBytes);
    }

    // JNI's modified UTF-8 differs from Android file names for supplementary characters.
    private static byte[] path(File file) throws IOException {
        String name = file.getAbsolutePath();
        if (name.indexOf('\0') >= 0 || !StandardCharsets.UTF_8.newEncoder().canEncode(name)) {
            throw new IOException("Invalid file path");
        }
        return name.getBytes(StandardCharsets.UTF_8);
    }

    /** Builds an immutable decoder configuration. Limits apply to each call. */
    public static final class Builder {
        private int threads = 4;
        private int bufferBudgetMiB = 40;
        private long maxApkBytes = 4L << 30;

        /** Sets the number of decoding workers (1 to 16). */
        public Builder setThreads(int count) {
            if (count < 1 || count > 16) {
                throw new IllegalArgumentException("threads must be in [1, 16]");
            }
            threads = count;
            return this;
        }

        /** Sets the packet budget per call (minimum 25 MiB, default 40 MiB). */
        public Builder setBufferBudgetMiB(int mib) {
            if (mib < MIN_BUFFER_BUDGET_MIB) {
                throw new IllegalArgumentException("bufferBudgetMiB must be at least "
                        + MIN_BUFFER_BUDGET_MIB + " MiB");
            }
            bufferBudgetMiB = mib;
            return this;
        }

        /** Caps the declared APK size before allocating output. ARMv7 caps this at 0xffffffffL. */
        public Builder setMaxApkBytes(long bytes) {
            if (bytes <= 0) {
                throw new IllegalArgumentException("maxApkBytes must be positive");
            }
            maxApkBytes = bytes;
            return this;
        }

        /** Creates a decoder. Later builder changes will not affect it. */
        public StorePack build() {
            return new StorePack(this);
        }
    }
}
