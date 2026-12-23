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

    /** Uses 4 workers, automatic packet budgeting (O1 40 MiB, O2 100 MiB, O3 133 MiB, O4 178 MiB)
     * and a 4 GiB output limit (4 GiB minus one byte on ARMv7). */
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
     * Accepts a single download, including O4, and writes a new local APK.
     * The stream is read on this thread and left open. The parent directory
     * must exist. No target is published on failure.
     */
    public long restoreToFile(InputStream source, File target) throws IOException {
        Objects.requireNonNull(source, "source");
        return NativeBridge.restoreToFile(source, path(Objects.requireNonNull(target, "target")),
                                          maxApkBytes, threads, bufferBudgetBytes);
    }

    /**
     * Opens one O4 index and a private working file shared by its range requests.
     * The working file may be new, empty, or an interrupted file of the exact
     * APK length. The caller owns it exclusively and publishes it after finish().
     * Use try-with-resources. The index can also be a complete local O4 archive.
     */
    public O4Session openFileRestore(File index, File workingApk) throws IOException {
        return new O4Session(path(Objects.requireNonNull(index, "index")),
                path(Objects.requireNonNull(workingApk, "workingApk")),
                maxApkBytes, threads, bufferBudgetBytes);
    }

    /**
     * Reads exactly one O1, O2 or O3 APKR through EOF and writes APK bytes in order.
     * O4 requires positioned output. Use restoreToFile or restoreFile for O4.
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

    /**
     * Restores one standalone APKR part from the split command through EOF.
     * Append parts in manifest order when sharing an output stream. Neither
     * stream is closed or flushed. A failed call may have written a prefix.
     *
     * @return number of APK bytes written for this part
     * @throws IOException on stream, format or resource limit errors
     */
    public long restoreSegment(InputStream input, OutputStream output) throws IOException {
        return restore(input, output);
    }

    /**
     * Streams a standalone APKR part into an existing, pre-sized working file.
     * The offset is in the restored APK. The SDK does not close the input,
     * resize the file or publish it. Only disjoint ranges may run concurrently.
     * Set maxApkBytes to the manifest's part length and check the return value.
     * On failure, retry the entire part at the same offset.
     *
     * @return number of APK bytes written for this part
     * @throws IllegalArgumentException if apkOffset is negative
     * @throws IOException on invalid data, insufficient space in the target or I/O errors
     */
    public long restoreSegment(InputStream input, File target, long apkOffset) throws IOException {
        Objects.requireNonNull(input, "input");
        return restoreAt(input, null, target, apkOffset);
    }

    /**
     * Restores a complete local APKR part using positioned file I/O. Source
     * and target must be distinct regular files. The same sizing, concurrency
     * and retry rules as restoreSegment(InputStream, File, long) apply.
     *
     * @return number of APK bytes written for this part
     * @throws IllegalArgumentException if apkOffset is negative
     * @throws IOException on invalid data, insufficient space in the target or I/O errors
     */
    public long restoreFileSegment(File source, File target, long apkOffset) throws IOException {
        byte[] input = path(Objects.requireNonNull(source, "source"));
        return restoreAt(null, input, target, apkOffset);
    }

    private long restoreAt(InputStream stream, byte[] source, File target, long apkOffset)
            throws IOException {
        if (apkOffset < 0) {
            throw new IllegalArgumentException("apkOffset must be non-negative");
        }
        byte[] output = path(Objects.requireNonNull(target, "target"));
        return NativeBridge.restoreSegment(stream, source, output, apkOffset, maxApkBytes,
                                           threads, bufferBudgetBytes);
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
        // JNI treats zero as automatic. Passing 40 explicitly must stay fixed for O2.
        private int bufferBudgetMiB;
        private long maxApkBytes = 4L << 30;

        /** Sets the number of decoding workers (1 to 16). */
        public Builder setThreads(int count) {
            if (count < 1 || count > 16) {
                throw new IllegalArgumentException("threads must be in [1, 16]");
            }
            threads = count;
            return this;
        }

        /** Fixes the packet budget (minimum 25 MiB). Without this
         * setting, each restore starts at 40 MiB and uses 100 MiB from the
         * first structured O2 frame, 133 MiB for O3 or 178 MiB for O4.
         * O3 requires room for the
         * Zstd window, decoder overhead and one record. An insufficient
         * budget results in IOException. This is not a process memory limit. */
        public Builder setBufferBudgetMiB(int mib) {
            if (mib < MIN_BUFFER_BUDGET_MIB) {
                throw new IllegalArgumentException("bufferBudgetMiB must be at least "
                        + MIN_BUFFER_BUDGET_MIB + " MiB");
            }
            bufferBudgetMiB = mib;
            return this;
        }

        /** Caps bytes restored per call before writing. For split input, use the
         * part's APK length, excluding its offset. ARMv7 caps this at 0xffffffffL. */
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
