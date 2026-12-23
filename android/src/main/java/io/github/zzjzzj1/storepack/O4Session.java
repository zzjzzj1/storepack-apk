package io.github.zzjzzj1.storepack;

import java.io.Closeable;
import java.io.IOException;
import java.io.InputStream;
import java.util.Objects;

/**
 * One O4 working file and one shared native budget. Concurrent requests run
 * on the caller's download threads. No InputStream crosses threads. Close
 * after all requests have returned, even when cancelling the download.
 */
public final class O4Session implements Closeable {
    private static final int CLOSE = 0, GROUP_COUNT = 1, APK_SIZE = 2;
    private static final int REUSE = 3, FINISH = 4, SYNC = 5;
    private long handle;
    private int active;

    O4Session(byte[] index, byte[] output, long limit, int threads, long budget) throws IOException {
        handle = NativeBridge.openO4(index, output, limit, threads, budget);
    }

    private synchronized long enter() throws IOException {
        if (handle == 0) throw new IOException("O4 session closed");
        ++active;
        return handle;
    }

    private synchronized void leave() {
        --active;
    }

    private long action(int command, int group) throws IOException {
        long id = enter();
        try {
            return NativeBridge.o4Action(id, command, group);
        } finally {
            leave();
        }
    }

    public int getGroupCount() throws IOException {
        return (int) action(GROUP_COUNT, 0);
    }

    public long getApkBytes() throws IOException {
        return action(APK_SIZE, 0);
    }

    /** Restore one complete group. The stream remains open. */
    public long restoreGroup(int group, InputStream input) throws IOException {
        return restoreGroups(group, 1, input);
    }

    /**
     * Consume exactly the indicated consecutive groups through EOF. Use the
     * manifest's firstGroup and groupCount for multi-group responses. A failed
     * request can be replayed in full. Completed or busy groups are rejected.
     */
    public long restoreGroups(int firstGroup, int groupCount, InputStream input) throws IOException {
        Objects.requireNonNull(input, "input");
        if (firstGroup < 0 || groupCount < 1) throw new IllegalArgumentException("Invalid O4 range");
        long id = enter();
        try {
            return NativeBridge.restoreGroups(id, firstGroup, groupCount, input);
        } finally {
            leave();
        }
    }

    /**
     * After reopening, read the group's existing APK ranges and verify their
     * checksum. A false result leaves the group missing. Only reuse output
     * associated with this exact distribution. Validate the final APK normally.
     */
    public boolean reuseGroup(int group) throws IOException {
        if (group < 0) throw new IllegalArgumentException("Invalid O4 group");
        return action(REUSE, group) != 0;
    }

    /** Flush file data before the caller persists a list of completed groups. */
    public void syncData() throws IOException {
        action(SYNC, 0);
    }

    /** Return the APK length only if every group completed. Does not rename or flush. */
    public long finish() throws IOException {
        return action(FINISH, 0);
    }

    /** Release native resources without publishing or deleting the working file. */
    @Override public synchronized void close() throws IOException {
        if (active != 0) throw new IOException("O4 requests still active");
        if (handle != 0) {
            NativeBridge.o4Action(handle, CLOSE, 0);
            handle = 0;
        }
    }
}
