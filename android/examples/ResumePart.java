package example;

import io.github.zzjzzj1.storepack.StorePack;
import java.io.EOFException;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.io.SequenceInputStream;
import java.net.HttpURLConnection;

/** One standalone APKR part per call. Run on a worker thread. */
public final class ResumePart {
    private ResumePart() {}

    /**
     * The downloader owns the unconnected GET and disconnects it in finally.
     * This example assumes a strong, quoted ETag for the immutable part.
     * Use a private, append-only cache of the contiguous bytes for that ETag.
     * Serialize attempts for this range and reuse the pre-sized working APK.
     */
    public static long restore(HttpURLConnection request, String etag,
                               File partial, long apkrLength,
                               File workingApk, long apkOffset, long apkLength) throws IOException {
        long saved = partial.length();
        if (apkrLength <= 0 || saved > apkrLength || apkLength <= 0 || apkOffset < 0
                || apkOffset > workingApk.length() - apkLength
                || partial.getCanonicalFile().equals(workingApk.getCanonicalFile())) {
            throw new IOException("Invalid cache or APK range");
        }
        StorePack sdk = new StorePack.Builder().setThreads(2).setMaxApkBytes(apkLength).build();
        long written;
        if (saved == apkrLength) {
            written = sdk.restoreFileSegment(partial, workingApk, apkOffset);
        } else {
            long start = checkResponse(request, etag, saved, apkrLength);
            // A full 200 response replaces the old prefix. Only a checked 206 appends.
            try (InputStream body = request.getInputStream();
                 FileOutputStream append = new FileOutputStream(partial, start != 0);
                 FileInputStream cache = new FileInputStream(partial);
                 InputStream fullPart = new SequenceInputStream(
                         new Slice(cache, start, null),
                         new Slice(body, apkrLength - start, append))) {
                written = sdk.restoreSegment(fullPart, workingApk, apkOffset);
            }
        }
        if (written != apkLength || partial.length() != apkrLength) {
            throw new IOException("Incomplete part");
        }
        // The caller verifies the result and persists completion before deleting the cache.
        return written;
    }

    private static long checkResponse(HttpURLConnection request, String etag,
                                      long saved, long total) throws IOException {
        if (etag == null || etag.length() < 2 || !etag.startsWith("\"") || !etag.endsWith("\"")) {
            throw new IOException("Expected a strong ETag for this part");
        }
        request.setRequestProperty("Accept-Encoding", "identity");
        if (saved > 0) {
            request.setRequestProperty("Range", "bytes=" + saved + "-");
            request.setRequestProperty("If-Range", etag);
        }
        int status = request.getResponseCode();
        String coding = request.getContentEncoding();
        if (!etag.equals(request.getHeaderField("ETag"))
                || (coding != null && !"identity".equalsIgnoreCase(coding))) {
            throw new IOException("Part identity or encoding changed");
        }
        if (status == HttpURLConnection.HTTP_OK) return 0;
        String range = "bytes " + saved + "-" + (total - 1) + "/" + total;
        if (saved > 0 && status == HttpURLConnection.HTTP_PARTIAL
                && range.equals(request.getHeaderField("Content-Range"))) {
            return saved;
        }
        throw new IOException("Unexpected HTTP status or range for this part");
    }

    /** Borrow the streams owned by restore. Only the network slice extends the cache. */
    private static final class Slice extends InputStream {
        private final InputStream source;
        private final OutputStream copy;
        private final byte[] single = new byte[1];
        private long remaining;

        Slice(InputStream source, long length, OutputStream copy) {
            this.source = source;
            this.remaining = length;
            this.copy = copy;
        }

        @Override public int read() throws IOException {
            return read(single, 0, 1) == -1 ? -1 : single[0] & 255;
        }

        @Override public int read(byte[] b, int off, int len) throws IOException {
            if (off < 0 || len < 0 || off > b.length - len) throw new IndexOutOfBoundsException();
            if (len == 0) return 0;
            if (remaining == 0) {
                if (copy != null && source.read() != -1) throw new IOException("Extra part data");
                return -1;
            }
            int n = source.read(b, off, (int) Math.min(remaining, len));
            if (n <= 0) throw new EOFException("Short part data");
            if (copy != null) copy.write(b, off, n);
            remaining -= n;
            return n;
        }
    }
}
