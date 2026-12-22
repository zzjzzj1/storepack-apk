package example;

import android.content.IntentSender;
import android.content.pm.PackageInstaller;
import io.github.zzjzzj1.storepack.StorePack;
import java.io.File;
import java.io.FileInputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;

/** One signed base APK per session. Call on a worker thread. */
public final class StoreInstall {
    private StoreInstall() {}

    /** Downloads that require resumability can finish downloading to disk first. */
    public static void fromFile(PackageInstaller installer, File apkr, long expectedApkBytes,
                                IntentSender statusReceiver) throws IOException {
        try (InputStream input = new FileInputStream(apkr)) {
            fromStream(installer, input, expectedApkBytes, statusReceiver);
        }
    }

    /**
     * Borrow a complete APKR response body. Caller checks HTTP status, verifies
     * trusted metadata, owns the network call and closes the response body.
     */
    public static void fromStream(PackageInstaller installer, InputStream input,
                                  long expectedApkBytes, IntentSender statusReceiver)
            throws IOException {
        StorePack sdk = new StorePack.Builder().setMaxApkBytes(expectedApkBytes).build();
        PackageInstaller.SessionParams params = new PackageInstaller.SessionParams(
                PackageInstaller.SessionParams.MODE_FULL_INSTALL);
        params.setSize(expectedApkBytes);
        int id = installer.createSession(params);
        boolean submitted = false;
        try (PackageInstaller.Session session = installer.openSession(id)) {
            try (OutputStream output = session.openWrite("base.apk", 0, expectedApkBytes)) {
                long written = sdk.restore(input, output);
                if (written != expectedApkBytes) {
                    throw new IOException("Unexpected APK size: " + written);
                }
                // Optional. Use the original stream returned by openWrite.
                session.fsync(output);
            }
            // Perform any required store-specific validation here, before commit.
            session.commit(statusReceiver);
            submitted = true;
        } catch (IOException | RuntimeException | Error failure) {
            if (!submitted) {
                try {
                    installer.abandonSession(id);
                } catch (RuntimeException cleanup) {
                    failure.addSuppressed(cleanup);
                }
            }
            throw failure;
        }
    }
}
