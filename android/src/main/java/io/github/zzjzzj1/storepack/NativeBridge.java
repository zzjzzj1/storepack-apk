package io.github.zzjzzj1.storepack;

import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;

final class NativeBridge {
    static {
        System.loadLibrary("storepack_jni");
    }

    private NativeBridge() {}

    static native long restoreFile(byte[] source, byte[] target, long limit, int threads,
                                   long budget) throws IOException;

    static native long restore(InputStream source, OutputStream target, long limit,
                               int threads, long budget) throws IOException;

    static native long restoreToFile(InputStream source, byte[] target, long limit, int threads,
                                    long budget) throws IOException;
    static native long openO4(byte[] index, byte[] work, long limit, int threads, long budget)
            throws IOException;
    static native long restoreGroups(long session, int first, int count, InputStream source)
            throws IOException;
    static native long o4Action(long session, int action, int group) throws IOException;

    // Exactly one of stream and source is non-null.
    static native long restoreSegment(InputStream stream, byte[] source, byte[] target,
                                      long apkOffset, long limit, int threads, long budget)
            throws IOException;
}
