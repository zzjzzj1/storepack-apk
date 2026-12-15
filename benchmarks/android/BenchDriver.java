package io.github.zzjzzj1.storepack.demo;

import java.io.File;

/** Run one Demo measurement in a fresh ART process. */
public final class BenchDriver implements Benchmark.Progress {
    static {
        System.loadLibrary("trialclock");
    }
    private static native long cpu();
    private static native long rss();
    private static native long mask();
    private static native long prepare(String path, boolean hot);
    private static native long boot();

    private final String path;
    private final boolean hot;
    private long start, finish, peak, mask0, mask1, t0, t1, state;

    BenchDriver(File file, boolean h) {
        path = file.getAbsolutePath();
        hot = h;
    }

    // Source has already read the header. Prepare and verify the cache after that read.
    @Override
    public void update(String msg) {
        if (start != 0)
            throw new AssertionError("Only one method per process");
        state = prepare(path, hot);
        if (state < 0)
            throw new AssertionError("cache preparation failed " + state);
        if ((state >>> 32) != (hot ? (state & 0xffffffffL) : 0)) {
            System.out.println("RETRY_CACHE " + (state >>> 32) + " " + (state & 0xffffffffL));
            System.exit(32);
        }
        mask0 = mask();
        t0 = boot();
        start = cpu();
    }

    // The first cancellation check after update() follows the Demo wall timer.
    @Override
    public boolean cancelled() {
        if (start != 0 && finish == 0) {
            finish = cpu();
            t1 = boot();
            peak = rss();
            mask1 = mask();
        }
        return false;
    }

    public static void main(String[] args) throws Exception {
        File dir = new File(args[0]);
        boolean z = args[1].equals("zstd"), stream = args[1].equals("stream");
        if (!z && !stream && !args[1].equals("file"))
            throw new IllegalArgumentException("method");
        if (!args[2].equals("warm") && !args[2].equals("cold"))
            throw new IllegalArgumentException("cache");
        long size = Long.parseLong(args[3]);
        File file = new File(dir, z ? "base.apk.zst" : "store.apkr");
        Benchmark.Source input = new Benchmark.Source(file.getName(), file);
        if (input.storePack == z)
            throw new AssertionError("format");
        Benchmark.Options opt = new Benchmark.Options();
        opt.stream = stream;
        opt.rounds = 1;
        if (opt.threads != 4 || opt.budget != 40 || opt.limitMiB != 4096)
            throw new AssertionError("defaults");
        BenchDriver meter = new BenchDriver(file, args[2].equals("warm"));
        Benchmark task = new Benchmark(opt, dir, meter);
        Benchmark.Result r = task.run(z ? null : input, z ? input : null);
        long ns = (z ? r.zstd : r.sp)[0];
        if (r.bytes != size || !r.output.isFile() || ns <= 0 || meter.finish <= meter.start
            || meter.peak <= 0 || meter.t1 - meter.t0 < ns)
            throw new AssertionError("elapsed or bytes");
        System.out.println("RESULT " + args[1] + " " + args[2] + " " + input.bytes + " " + r.bytes
            + " " + ns + " " + (meter.finish - meter.start) + " " + meter.peak + " "
            + (meter.state >>> 32) + " " + (meter.state & 0xffffffffL) + " " + meter.mask0 + " "
            + meter.mask1 + " " + meter.t0 + " " + meter.t1);
    }
}
