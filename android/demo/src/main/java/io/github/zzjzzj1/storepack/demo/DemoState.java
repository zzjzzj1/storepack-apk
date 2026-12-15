package io.github.zzjzzj1.storepack.demo;

import android.content.ContentResolver;
import android.content.Context;
import android.database.Cursor;
import android.net.Uri;
import android.os.Handler;
import android.os.Looper;
import android.provider.OpenableColumns;

import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.InterruptedIOException;
import java.io.OutputStream;
import java.util.List;
import java.util.UUID;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/** Retained across configuration changes. All UI state is published on the main thread. */
final class DemoState implements Benchmark.Progress {
    private final ExecutorService io = Executors.newSingleThreadExecutor();
    private final Handler main = new Handler(Looper.getMainLooper());
    private final ContentResolver resolver;
    private final File dir;
    private volatile boolean stop;
    private boolean disposed;
    private interface Task { Runnable perform() throws IOException; }

    final Benchmark.Options options = new Benchmark.Options();
    Benchmark.Source sp, zstd;
    Benchmark.Result result;
    Runnable render;
    boolean busy, running;
    String status = "";
    String notice = "";

    DemoState(Context app) {
        resolver = app.getContentResolver();
        dir = new File(app.getCacheDir(), "bench-" + UUID.randomUUID());
        io.execute(() -> {
            File[] old = app.getCacheDir().listFiles();
            if (old != null) for (File d : old) {
                if (d.getName().startsWith("bench-") && !d.equals(dir)) clearDirectory(d);
            }
        });
    }

    boolean pair() { return sp != null && zstd != null; }

    void refresh() { if (render != null) render.run(); }

    void invalidateResult() {
        Benchmark.Result old = result;
        result = null;
        if (old != null) io.execute(() -> old.output.delete());
        notice = "";
    }

    void remove(boolean storePack) {
        if (busy) return;
        Benchmark.Source source = storePack ? sp : zstd;
        if (source != null) io.execute(() -> source.file.delete());
        if (storePack) sp = null; else zstd = null;
        options.rounds = 1;
        invalidateResult();
        refresh();
    }

    public boolean cancelled() { return stop; }
    public void update(String message) {
        main.post(() -> {
            if (!disposed && busy && !stop) {
                status = message;
                refresh();
            }
        });
    }

    void cancel() {
        stop = true;
        status = "正在停止，等待当前操作结束";
        refresh();
    }

    private void submit(String label, Task task) {
        if (busy || disposed) return;
        status = label;
        busy = true;
        stop = false;
        notice = "";
        refresh();
        io.execute(() -> {
            try {
                Runnable success = task.perform();
                main.post(() -> finish(success));
            } catch (IOException | RuntimeException | LinkageError e) {
                String message = e.getMessage();
                main.post(() -> finish(() -> notice = stop ? "已停止" :
                        (message == null ? e.getClass().getSimpleName() : message)));
            }
        });
    }

    private void finish(Runnable update) {
        if (disposed) return;
        busy = false;
        running = false;
        status = "";
        update.run();
        refresh();
    }

    void start() {
        if (busy || (sp == null && zstd == null)) return;
        invalidateResult();
        running = true;
        submit("准备还原", () -> {
            Benchmark.Result r = new Benchmark(options, dir, this).run(sp, zstd);
            return () -> result = r;
        });
    }

    private String displayName(Uri uri) {
        try (Cursor c = resolver.query(uri, new String[]{OpenableColumns.DISPLAY_NAME}, null, null, null)) {
            if (c != null && c.moveToFirst() && !c.isNull(0)) {
                return c.getString(0).replace('/', '_').replace('\\', '_');
            }
        }
        return "download";
    }

    private void copy(InputStream in, OutputStream out) throws IOException {
        if (in == null || out == null) throw new IOException("无法打开所选文件");
        byte[] block = new byte[Benchmark.BLOCK];
        int n;
        while ((n = in.read(block)) != -1) {
            if (stop) throw new InterruptedIOException("已停止");
            if (n == 0) throw new IOException("文件提供方没有返回数据");
            out.write(block, 0, n);
        }
    }

    private Benchmark.Source stage(Uri uri) throws IOException {
        String name = displayName(uri);
        if (!dir.isDirectory() && !dir.mkdirs()) throw new IOException("无法创建测试目录");
        File f = File.createTempFile("input-", ".bin", dir);
        try {
            try (InputStream in = resolver.openInputStream(uri); OutputStream out = new FileOutputStream(f)) {
                copy(in, out);
            }
            return new Benchmark.Source(name, f);
        } catch (IOException | RuntimeException e) {
            f.delete();
            throw e;
        }
    }

    void load(List<Uri> selected) {
        submit("正在导入", () -> {
            if (selected.isEmpty() || selected.size() > 2) throw new IOException("一次可选一个 APKR 和一个 ZST");
            Benchmark.Source[] incoming = new Benchmark.Source[2];
            try {
                for (int i = 0; i < selected.size(); i++) {
                    update("导入文件 " + (i + 1) + " / " + selected.size());
                    Benchmark.Source source = stage(selected.get(i));
                    int index = source.storePack ? 0 : 1;
                    if (incoming[index] != null) {
                        source.file.delete();
                        throw new IOException("请选择不同格式的两份文件");
                    }
                    incoming[index] = source;
                }
            } catch (IOException | RuntimeException e) {
                for (Benchmark.Source s : incoming) if (s != null) s.file.delete();
                throw e;
            }
            return () -> {
                if (incoming[0] != null) {
                    if (sp != null) discard(sp);
                    sp = incoming[0];
                }
                if (incoming[1] != null) {
                    if (zstd != null) discard(zstd);
                    zstd = incoming[1];
                }
                invalidateResult();
            };
        });
    }

    private void discard(Benchmark.Source source) {
        io.execute(() -> source.file.delete());
    }

    void export(Uri to) {
        if (result == null) return;
        File apk = result.output;
        submit("正在导出 APK", () -> {
            try (InputStream in = new FileInputStream(apk); OutputStream out = resolver.openOutputStream(to, "wt")) {
                copy(in, out);
            }
            return () -> notice = "APK 已保存";
        });
    }

    void dispose() {
        disposed = true;
        stop = true;
        render = null;
        io.execute(() -> clearDirectory(dir));
        io.shutdown();
    }

    private static void clearDirectory(File dir) {
        File[] items = dir.listFiles();
        if (items != null) for (File f : items) if (f.isFile()) f.delete();
        dir.delete();
    }
}
