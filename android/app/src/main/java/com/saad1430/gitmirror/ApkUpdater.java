package com.saad1430.gitmirror;

import android.content.Context;
import android.content.SharedPreferences;
import android.content.pm.PackageInfo;
import android.content.pm.PackageManager;
import android.content.pm.Signature;
import android.os.Build;

import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.util.Arrays;

/**
 * Downloads the APK of a newer version inside the app and remembers it, so the update button can offer
 * "Install" again later without downloading the file a second time. The state lives in statics and
 * preferences, so it survives the screen being recreated and the app being closed.
 *
 * Life cycle of one version: AVAILABLE -> DOWNLOADING -> READY (-> installed, file removed on next start)
 * with FAILED as a side branch (retry) and "dismiss" removing the file and hiding the button.
 */
final class ApkUpdater {
    enum State { AVAILABLE, DOWNLOADING, READY, FAILED }

    private static final String PREFS = "updater";
    private static final String KEY_VERSION = "ready_version";
    private static final String KEY_PATH = "ready_path";
    private static final String KEY_SIZE = "ready_size";

    private static final Object LOCK = new Object();
    private static boolean downloading;
    private static boolean cancelled;
    private static String downloadingVersion;
    private static long done;
    private static long total = -1;
    private static String failedVersion;
    private static String failure;

    private ApkUpdater() {}

    private static SharedPreferences prefs(Context c) {
        return c.getApplicationContext().getSharedPreferences(PREFS, Context.MODE_PRIVATE);
    }

    /** Cache folder; covered by the FileProvider paths so the installer can read the file. */
    private static File dir(Context c) {
        return new File(c.getApplicationContext().getCacheDir(), "updates");
    }

    // ---------- state ----------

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
            return total > 0 ? (int) Math.min(100, done * 100 / total) : -1;
        }
    }

    static long downloadedBytes() {
        synchronized (LOCK) {
            return done;
        }
    }

    static long totalBytes() {
        synchronized (LOCK) {
            return total;
        }
    }

    static String failure() {
        synchronized (LOCK) {
            return failure;
        }
    }

    /** The downloaded file for this version, or null when there is none or it no longer looks intact. */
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

    // ---------- download ----------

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
            done = 0;
            total = -1;
        }
        new Thread(() -> run(app, version, url), "git-mirror-update-download").start();
    }

    static void cancel() {
        synchronized (LOCK) {
            cancelled = true;
        }
    }

    private static void run(Context app, String version, String url) {
        String error = null;
        File dir = dir(app);
        File part = new File(dir, "update.apk.part");
        try {
            forget(app); // an older download is of no use any more
            if (!dir.isDirectory() && !dir.mkdirs()) {
                throw new IOException("Could not create a folder for the download.");
            }
            HttpURLConnection con = (HttpURLConnection) new URL(url).openConnection();
            con.setConnectTimeout(30_000);
            con.setReadTimeout(30_000);
            con.setInstanceFollowRedirects(true); // GitHub hands the file over from another host
            con.setRequestProperty("User-Agent", "Git-Mirror-Android");
            int code = con.getResponseCode();
            if (code / 100 != 2) {
                throw new IOException("The download server answered with error " + code + ".");
            }
            long length = con.getContentLengthLong();
            synchronized (LOCK) {
                total = length;
            }
            try (InputStream in = con.getInputStream(); FileOutputStream out = new FileOutputStream(part)) {
                byte[] buf = new byte[64 * 1024];
                for (int n; (n = in.read(buf)) > 0; ) {
                    synchronized (LOCK) {
                        if (cancelled) {
                            throw new IOException("cancelled");
                        }
                        done += n;
                    }
                    out.write(buf, 0, n);
                }
            }
            if (length > 0 && part.length() != length) {
                throw new IOException("The download was cut short. Please try again.");
            }
            String problem = verify(app, part);
            if (problem != null) {
                throw new IOException(problem);
            }
            File apk = new File(dir, "update-" + version.replaceAll("[^A-Za-z0-9._-]", "_") + ".apk");
            apk.delete();
            if (!part.renameTo(apk)) {
                throw new IOException("Could not save the downloaded file.");
            }
            prefs(app).edit().putString(KEY_VERSION, version).putString(KEY_PATH, apk.getAbsolutePath())
                    .putLong(KEY_SIZE, apk.length()).apply();
        } catch (IOException | RuntimeException e) {
            part.delete();
            boolean wasCancelled;
            synchronized (LOCK) {
                wasCancelled = cancelled;
            }
            error = wasCancelled ? null : String.valueOf(e.getMessage());
            if (!wasCancelled && (error == null || error.equals("null"))) {
                error = "The download failed. Check your connection and try again.";
            }
        } finally {
            synchronized (LOCK) {
                downloading = false;
                if (error != null) {
                    failure = error;
                    failedVersion = version;
                }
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

    // ---------- clean-up ----------

    /** Deletes the downloaded file and forgets it. */
    static void forget(Context c) {
        prefs(c).edit().clear().apply();
        File[] files = dir(c).listFiles();
        if (files != null) {
            for (File f : files) {
                f.delete();
            }
        }
    }

    /** Dismissing: stop a running download, delete the file and clear a failure. */
    static void discard(Context c) {
        cancel();
        synchronized (LOCK) {
            failure = null;
            failedVersion = null;
        }
        forget(c);
    }

    /** At start-up: a file that is no longer newer than the installed app (the update was installed) goes away. */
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
}
