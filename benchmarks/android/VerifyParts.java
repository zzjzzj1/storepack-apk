import io.github.zzjzzj1.storepack.StorePack;

import java.io.*;
import java.nio.*;
import java.security.MessageDigest;
import java.util.*;
import java.util.concurrent.*;

public class VerifyParts {
    static final byte[] BUF = new byte[131072];

    static final class Part {
        long offset, n, start, bytes;
        String digest;
        File local;

        Part(int i, String line) {
            String[] item = line.split(" ");
            offset = Long.parseLong(item[0]);
            n = Long.parseLong(item[1]);
            start = Long.parseLong(item[2]);
            bytes = Long.parseLong(item[3]);
            digest = item[4];
            local = new File("seg-" + i + ".bin");
        }

        void create(RandomAccessFile src) throws Exception {
            byte[] h = new byte[16];
            src.seek(0);
            src.readFully(h);
            ByteBuffer.wrap(h).order(ByteOrder.LITTLE_ENDIAN).putLong(8, n);
            src.seek(start);
            MessageDigest md = MessageDigest.getInstance("SHA-256");
            try (FileOutputStream dst = new FileOutputStream(local)) {
                md.update(h);
                dst.write(h);
                for (long left = bytes; left > 0; ) {
                    int take = (int) Math.min(left, BUF.length);
                    src.readFully(BUF, 0, take);
                    md.update(BUF, 0, take);
                    dst.write(BUF, 0, take);
                    left -= take;
                }
            }
            StringBuilder hex = new StringBuilder();
            for (byte b : md.digest()) {
                hex.append(Character.forDigit((b >> 4) & 15, 16));
                hex.append(Character.forDigit(b & 15, 16));
            }
            if (!hex.toString().equals(digest))
                throw new IOException("different CLI part " + local);
        }

        StorePack sdk() {
            return new StorePack.Builder()
                    .setThreads(2)
                    .setBufferBudgetMiB(25)
                    .setMaxApkBytes(n)
                    .build();
        }

        void assertSize(long size) throws IOException {
            if (size != n) throw new IOException("segment size");
        }
    }

    static void verify(File target, long n) throws Exception {
        if (target.length() != n) throw new IOException("wrong output length");
        Process p =
                new ProcessBuilder("./compare", "base.apk", target.getName(), Long.toString(n))
                        .redirectErrorStream(true)
                        .start();
        try (BufferedReader b = new BufferedReader(new InputStreamReader(p.getInputStream()))) {
            if (!"VERIFIED".equals(b.readLine()) || p.waitFor() != 0)
                throw new IOException("byte comparison failed");
        }
        if (!target.delete()) throw new IOException("temporary output cleanup");
    }

    static void restore(Part p, File dst, boolean fromFile) throws Exception {
        if (fromFile) p.assertSize(p.sdk().restoreFileSegment(p.local, dst, p.offset));
        else
            try (InputStream in = new FileInputStream(p.local)) {
                p.assertSize(p.sdk().restoreSegment(in, dst, p.offset));
            }
    }

    public static void main(String[] args) throws Exception {
        boolean o1 = args[0].equals("o1");
        File src = new File(o1 ? "o1.apkr" : "store.apkr");
        long expected = new File("base.apk").length();
        File dst = new File("checked.tmp");
        if (dst.exists() && !dst.delete()) throw new IOException("stale output");
        if (o1) {
            StorePack sp = new StorePack();
            if (sp.restoreFile(src, dst) != expected) throw new IOException("file count");
            verify(dst, expected);
            try (InputStream in = new FileInputStream(src);
                    OutputStream out = new FileOutputStream(dst)) {
                if (sp.restore(in, out) != expected) throw new IOException("stream count");
            }
            verify(dst, expected);
            System.out.println("O1_WHOLE_OK 2");
        }
        List<Part> parts = new ArrayList<>();
        try (RandomAccessFile file = new RandomAccessFile(src, "r");
                BufferedReader ranges = new BufferedReader(new FileReader(args[0] + ".ranges"))) {
            long n = 0;
            String line;
            while ((line = ranges.readLine()) != null) {
                Part p = new Part(parts.size(), line);
                if (p.offset != n || p.n <= 0) throw new IOException("bad manifest");
                n += p.n;
                p.create(file);
                parts.add(p);
            }
            if (n != expected) throw new IOException("bad total");
        }
        try (OutputStream out = new FileOutputStream(dst)) {
            for (Part p : parts)
                try (InputStream in = new FileInputStream(p.local)) {
                    p.assertSize(p.sdk().restoreSegment(in, out));
                }
        }
        verify(dst, expected);
        Collections.reverse(parts);
        ExecutorService exec = Executors.newFixedThreadPool(2);
        try {
            for (int i = 0; i < 2; i++) {
                final boolean fromFile = i == 1;
                try (RandomAccessFile file = new RandomAccessFile(dst, "rw")) {
                    file.setLength(expected);
                }
                List<Future<Void>> jobs = new ArrayList<>();
                for (final Part p : parts)
                    jobs.add(
                            exec.submit(
                                    new Callable<Void>() {
                                        public Void call() throws Exception {
                                            restore(p, dst, fromFile);
                                            return null;
                                        }
                                    }));
                for (Future<Void> job : jobs) job.get();
                verify(dst, expected);
            }
        } finally {
            exec.shutdownNow();
        }
        for (Part p : parts) if (!p.local.delete()) throw new IOException("part cleanup");
        System.out.println("SEGMENT_OK " + args[0] + " " + parts.size() + " " + expected + " 3");
    }
}
