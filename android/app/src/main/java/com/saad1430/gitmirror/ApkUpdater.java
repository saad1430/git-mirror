package com.saad1430.gitmirror;

import android.app.Activity;
import android.app.PendingIntent;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.content.pm.PackageInfo;
import android.content.pm.PackageManager;
import android.content.pm.Signature;
import android.net.Uri;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;
import android.provider.Settings;

import java.io.File;
import java.io.FileOutputStream;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.security.MessageDigest;
import java.util.Arrays;

/**
 * Downloads a release APK straight into a PackageInstaller session and verifies its SHA-256.
 * The screens still ask {@link #state} for progress. A file left by an older build can still be
 * installed from the cache; a new download is not kept, because the session hands it to Android.
 */
public final class ApkUpdater {

    public interface Listener {
        /** total may be -1 when the server sends no length. */
        void onProgress(long done, long total);
        /** Session committed; Android's install confirmation is next. */
        void onInstallPrompted();
        void onError(String message);
    }

    enum State { AVAILABLE, DOWNLOADING, READY, FAILED }

    private static final Handler MAIN = new Handler(Looper.getMainLooper());
    private static final String PREFS = "updater";
    private static final String KEY_VERSION = "ready_version";
    private static final String KEY_PATH = "ready_path";
    private static final String KEY_SIZE = "ready_size";

    private static final Object LOCK = new Object();
    private static boolean downloading;
    private static boolean cancelled;
    private static String downloadingVersion;
    private static long doneBytes;
    private static long totalBytes = -1;
    private static String failedVersion;
    private static String failure;
    private static String promptedVersion;

    private ApkUpdater() {}

    public static boolean canInstall(Context c) {
        return Build.VERSION.SDK_INT < 26 || c.getPackageManager().canRequestPackageInstalls();
    }

    /** Call when canInstall() is false; re-check in onResume() when the user returns. */
    public static void openInstallPermissionSettings(Activity a) {
        a.startActivity(new Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
                Uri.parse("package:" + a.getPackageName())));
    }

    /**
     * @param size           expected APK size in bytes, or &lt;= 0 if unknown
     * @param expectedSha256 hex digest from SHA256SUMS.txt, or null to skip the check
     */
    public static void downloadAndInstall(Context ctx, String apkUrl, long size,
                                          String expectedSha256, Listener l) {
        final Context app = ctx.getApplicationContext();
        new Thread(() -> {
            PackageInstallerSession sessionHolder = new PackageInstallerSession();
            HttpURLConnection conn = null;
            File copy = null;
            try {
                android.content.pm.PackageInstaller installer = app.getPackageManager().getPackageInstaller();
                android.content.pm.PackageInstaller.SessionParams params =
                        new android.content.pm.PackageInstaller.SessionParams(
                                android.content.pm.PackageInstaller.SessionParams.MODE_FULL_INSTALL);
                if (size > 0) {
                    params.setSize(size);
                }
                int sessionId = installer.createSession(params);
                android.content.pm.PackageInstaller.Session session = installer.openSession(sessionId);
                sessionHolder.session = session;

                conn = (HttpURLConnection) new URL(apkUrl).openConnection();
                conn.setConnectTimeout(15_000);
                conn.setReadTimeout(30_000);
                conn.setInstanceFollowRedirects(true);
                conn.setRequestProperty("User-Agent", "Git-Mirror-Updater");
                conn.connect();
                if (conn.getResponseCode() != 200) {
                    throw new Exception("Download failed: HTTP " + conn.getResponseCode());
                }
                final long total = conn.getContentLengthLong();
                MessageDigest sha = MessageDigest.getInstance("SHA-256");
                copy = File.createTempFile("update", ".apk", app.getCacheDir());

                try (InputStream in = conn.getInputStream();
                     OutputStream out = session.openWrite("base.apk", 0, total > 0 ? total : -1);
                     FileOutputStream check = new FileOutputStream(copy)) {
                    byte[] buf = new byte[64 * 1024];
                    long transferred = 0, lastReport = 0;
                    int n;
                    while ((n = in.read(buf)) != -1) {
                        if (isCancelled()) {
                            throw new Exception("cancelled");
                        }
                        out.write(buf, 0, n);
                        check.write(buf, 0, n);
                        sha.update(buf, 0, n);
                        transferred += n;
                        if (transferred - lastReport > 256 * 1024 || transferred == total) {
                            lastReport = transferred;
                            final long reported = transferred;
                            MAIN.post(() -> l.onProgress(reported, total));
                        }
                    }
                    session.fsync(out);
                }

                String actual = toHex(sha.digest());
                if (expectedSha256 != null && !expectedSha256.equalsIgnoreCase(actual)) {
                    throw new Exception("Checksum mismatch, update aborted");
                }
                String problem = verify(app, copy);
                if (problem != null) {
                    throw new Exception(problem);
                }

                Intent cb = new Intent(app, InstallResultReceiver.class).setPackage(app.getPackageName());
                int flags = PendingIntent.FLAG_UPDATE_CURRENT
                        | (Build.VERSION.SDK_INT >= 31 ? PendingIntent.FLAG_MUTABLE : 0);
                PendingIntent pi = PendingIntent.getBroadcast(app, sessionId, cb, flags);

                session.commit(pi.getIntentSender());
                session.close();
                sessionHolder.session = null;
                MAIN.post(l::onInstallPrompted);
            } catch (Exception e) {
                if (sessionHolder.session != null) {
                    try {
                        sessionHolder.session.abandon();
                    } catch (Exception ignored) {
                    }
                }
                final String msg = e.getMessage() != null ? e.getMessage() : e.toString();
                MAIN.post(() -> l.onError(msg));
            } finally {
                if (conn != null) {
                    conn.disconnect();
                }
                if (copy != null) {
                    copy.delete();
                }
            }
        }, "apk-updater").start();
    }

    /** Starts a download the screens can follow through {@link #state}. */
    static void download(Context context, String version, String url) {
        Context app = context.getApplicationContext();
        synchronized (LOCK) {
            if (downloading) {
                return;
            }
            downloading = true;
            cancelled = false;
            downloadingVersion = version;
            failure = null;
            failedVersion = null;
            promptedVersion = null;
            doneBytes = 0;
            totalBytes = -1;
        }
        forget(app);
        downloadAndInstall(app, url, 0, null, new Listener() {
            @Override
            public void onProgress(long done, long total) {
                synchronized (LOCK) {
                    doneBytes = done;
                    totalBytes = total;
                }
            }

            @Override
            public void onInstallPrompted() {
                synchronized (LOCK) {
                    downloading = false;
                    promptedVersion = version;
                }
            }

            @Override
            public void onError(String message) {
                synchronized (LOCK) {
                    downloading = false;
                    if (!"cancelled".equals(message)) {
                        failure = message == null || message.isEmpty()
                                ? "The download failed. Check your connection and try again."
                                : message;
                        failedVersion = version;
                    }
                }
            }
        });
    }

    /** True once, when this version's installer screen has just been opened. */
    static boolean takeInstallPrompt(String version) {
        synchronized (LOCK) {
            if (version != null && version.equals(promptedVersion)) {
                promptedVersion = null;
                return true;
            }
            return false;
        }
    }

    static State state(Context c, String version) {
        synchronized (LOCK) {
            if (downloading && version.equals(downloadingVersion)) {
                return State.DOWNLOADING;
            }
        }
        if (readyFile(c, version) != null) {
            return State.READY;
        }
        synchronized (LOCK) {
            if (failure != null && version.equals(failedVersion)) {
                return State.FAILED;
            }
        }
        return State.AVAILABLE;
    }

    /** 0-100, or -1 while the size is not known yet. */
    static int percent() {
        synchronized (LOCK) {
            return totalBytes > 0 ? (int) Math.min(100, doneBytes * 100 / totalBytes) : -1;
        }
    }

    static long downloadedBytes() {
        synchronized (LOCK) {
            return doneBytes;
        }
    }

    static long totalBytes() {
        synchronized (LOCK) {
            return totalBytes;
        }
    }

    static String failure() {
        synchronized (LOCK) {
            return failure;
        }
    }

    /** A file saved by an older build, or null. New downloads are not kept here. */
    static File readyFile(Context c, String version) {
        SharedPreferences p = prefs(c);
        if (!version.equals(p.getString(KEY_VERSION, null))) {
            return null;
        }
        String path = p.getString(KEY_PATH, null);
        File f = path == null ? null : new File(path);
        if (f == null || !f.isFile() || f.length() != p.getLong(KEY_SIZE, -1)) {
            return null;
        }
        return f;
    }

    static void discard(Context c) {
        synchronized (LOCK) {
            cancelled = true;
            failure = null;
            failedVersion = null;
            promptedVersion = null;
        }
        forget(c);
    }

    /** At start-up: a file that is no longer newer than the installed app goes away. */
    static void cleanup(Context c) {
        synchronized (LOCK) {
            if (downloading) {
                return;
            }
        }
        String path = prefs(c).getString(KEY_PATH, null);
        if (path == null) {
            return;
        }
        File f = new File(path);
        boolean stale = !f.isFile();
        if (!stale) {
            try {
                PackageManager pm = c.getPackageManager();
                PackageInfo archive = pm.getPackageArchiveInfo(path, 0);
                PackageInfo mine = pm.getPackageInfo(c.getPackageName(), 0);
                stale = archive == null || versionCode(archive) <= versionCode(mine);
            } catch (PackageManager.NameNotFoundException e) {
                stale = false;
            }
        }
        if (stale) {
            forget(c);
        }
    }

    private static boolean isCancelled() {
        synchronized (LOCK) {
            return cancelled;
        }
    }

    private static SharedPreferences prefs(Context c) {
        return c.getApplicationContext().getSharedPreferences(PREFS, Context.MODE_PRIVATE);
    }

    private static File dir(Context c) {
        return new File(c.getApplicationContext().getCacheDir(), "updates");
    }

    private static void forget(Context c) {
        prefs(c).edit().clear().apply();
        File[] files = dir(c).listFiles();
        if (files != null) {
            for (File f : files) {
                f.delete();
            }
        }
    }

    /** Null when the file is a newer Git Mirror signed by the same key, otherwise what is wrong with it. */
    @SuppressWarnings("deprecation")
    private static String verify(Context app, File apk) {
        PackageManager pm = app.getPackageManager();
        int flags = Build.VERSION.SDK_INT >= 28 ? PackageManager.GET_SIGNING_CERTIFICATES : PackageManager.GET_SIGNATURES;
        PackageInfo update = pm.getPackageArchiveInfo(apk.getAbsolutePath(), flags);
        if (update == null) {
            return "The downloaded file is not a valid app. Please try again.";
        }
        if (!app.getPackageName().equals(update.packageName)) {
            return "The downloaded file is not a Git Mirror update.";
        }
        try {
            PackageInfo mine = pm.getPackageInfo(app.getPackageName(), flags);
            if (versionCode(update) <= versionCode(mine)) {
                return "The downloaded file is not newer than the version you have.";
            }
            Signature[] a = signatures(update);
            Signature[] b = signatures(mine);
            if (a != null && b != null && a.length > 0 && b.length > 0 && !Arrays.equals(a, b)) {
                return "The new version is signed with a different key than the installed one, so Android would refuse "
                        + "to install it over this app. Uninstall first (back up your mirrors in Settings), then install it.";
            }
        } catch (PackageManager.NameNotFoundException ignored) {
        }
        return null;
    }

    @SuppressWarnings("deprecation")
    private static long versionCode(PackageInfo info) {
        return Build.VERSION.SDK_INT >= 28 ? info.getLongVersionCode() : info.versionCode;
    }

    @SuppressWarnings("deprecation")
    private static Signature[] signatures(PackageInfo info) {
        if (Build.VERSION.SDK_INT >= 28) {
            return info.signingInfo == null ? null : info.signingInfo.getApkContentsSigners();
        }
        return info.signatures;
    }

    private static String toHex(byte[] b) {
        StringBuilder sb = new StringBuilder(b.length * 2);
        for (byte x : b) {
            sb.append(String.format("%02x", x));
        }
        return sb.toString();
    }

    /** Holds the session so a failure can abandon it after the try-with-resources block. */
    private static final class PackageInstallerSession {
        android.content.pm.PackageInstaller.Session session;
    }
}
