package com.saad1430.gitmirror;

import android.Manifest;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.content.pm.PackageManager;
import android.net.Uri;
import android.os.Build;
import android.os.Environment;
import android.provider.DocumentsContract;
import android.provider.Settings;

import androidx.core.content.ContextCompat;

import java.io.File;
import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.StandardCopyOption;

/**
 * Where Git Mirror keeps its files. By default that is the app's own folder; the user can pick another
 * folder, which then gets the same layout as the desktop app:
 * <pre>
 *   downloads/  kept release files        logs/    log files
 *   cache/      local copies of sources   stats/   runs.csv, summary.json
 *   state/      the database              backup/  backups the user saved
 * </pre>
 * The saved sign-in token always stays in the private folder, never in a folder the user picked.
 */
final class StorageLocation {
    private static final String PREFS = "storage";
    private static final String KEY_PATH = "path";
    private static final String KEY_SETUP_DONE = "setup_done";
    private static final String KEY_NOTICE = "notice";

    private static final String DATABASE = "git-mirror.db";

    static final String[] SUBFOLDERS = {"downloads", "logs", "cache", "state", "stats", "backup"};

    /** The folder the engine was started with in this process. */
    private static volatile File active;

    private StorageLocation() {}

    private static SharedPreferences prefs(Context c) {
        return c.getApplicationContext().getSharedPreferences(PREFS, Context.MODE_PRIVATE);
    }

    /** The app's own folder (same one the earlier versions used). Holds the token, and the data by default. */
    static File privateDir(Context c) {
        return new File(c.getApplicationContext().getFilesDir(), "Git-Mirror");
    }

    /** The folder the user picked, or "" when the default is used. */
    static String chosenPath(Context c) {
        return prefs(c).getString(KEY_PATH, "");
    }

    static boolean usesCustomFolder(Context c) {
        return !chosenPath(c).isEmpty();
    }

    /**
     * Whether the first-run question has been answered. Installs that already have data count as answered,
     * so an update never interrupts them; they can change the folder in Settings.
     */
    static boolean setupDone(Context c) {
        if (prefs(c).getBoolean(KEY_SETUP_DONE, false)) {
            return true;
        }
        File priv = privateDir(c);
        if (new File(priv, "git-mirror.db").exists() || new File(priv, "state/git-mirror.db").exists()) {
            markSetupDone(c);
            return true;
        }
        return false;
    }

    static void markSetupDone(Context c) {
        prefs(c).edit().putBoolean(KEY_SETUP_DONE, true).apply();
    }

    /** Saves the choice. An empty path means the default folder. */
    static void save(Context c, String path) {
        prefs(c).edit().putString(KEY_PATH, path).putBoolean(KEY_SETUP_DONE, true).apply();
    }

    /**
     * The folder to start the engine with. If the chosen folder can't be used right now (SD card removed,
     * access taken away), the default folder is used for this run and a notice is left for the screen.
     */
    static File resolve(Context c) {
        String path = chosenPath(c);
        File dir = privateDir(c);
        if (!path.isEmpty()) {
            File chosen = new File(path);
            String problem = check(c, chosen);
            if (problem == null) {
                dir = chosen;
            } else {
                prefs(c).edit().putString(KEY_NOTICE, "Could not use your storage folder " + path + " (" + problem
                        + "). Git Mirror is using its default folder for now; nothing in your folder was changed. "
                        + "Fix the problem and reopen Git Mirror, or pick another folder in Settings.").apply();
            }
        }
        try {
            prepare(dir);
        } catch (IOException e) {
            // The engine reports a clear error itself if the folder really is unusable
        }
        active = dir;
        return dir;
    }

    /** The folder the running engine uses. */
    static File active(Context c) {
        File dir = active;
        return dir != null ? dir : privateDir(c);
    }

    /** A one-time message about a fallback to the default folder, or null. */
    static String takeNotice(Context c) {
        String notice = prefs(c).getString(KEY_NOTICE, null);
        if (notice != null) {
            prefs(c).edit().remove(KEY_NOTICE).apply();
        }
        return notice;
    }

    /** Creates the folder layout. */
    static void prepare(File root) throws IOException {
        for (String name : SUBFOLDERS) {
            File sub = new File(root, name);
            if (!sub.isDirectory() && !sub.mkdirs()) {
                throw new IOException("could not create " + sub);
            }
        }
        // Keeps cached repositories out of the gallery and media scans
        File nomedia = new File(root, "cache/.nomedia");
        if (!nomedia.exists()) {
            nomedia.createNewFile();
        }
    }

    // ---------- access to shared storage ----------

    static boolean hasAccess(Context c) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            return Environment.isExternalStorageManager();
        }
        return ContextCompat.checkSelfPermission(c, Manifest.permission.WRITE_EXTERNAL_STORAGE)
                == PackageManager.PERMISSION_GRANTED;
    }

    /** Android 11+: the system page where the user turns on "All files access" for this app. */
    static Intent accessSettingsIntent(Context c) {
        Intent intent = new Intent(Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION,
                Uri.parse("package:" + c.getPackageName()));
        if (intent.resolveActivity(c.getPackageManager()) == null) {
            intent = new Intent(Settings.ACTION_MANAGE_ALL_FILES_ACCESS_PERMISSION);
        }
        return intent;
    }

    /** Null when the folder can be used, otherwise a short reason. */
    static String check(Context c, File dir) {
        if (!hasAccess(c)) {
            return "Git Mirror no longer has permission to use shared storage";
        }
        if (!dir.isDirectory() && !dir.mkdirs()) {
            return "the folder does not exist and could not be created";
        }
        try {
            File probe = File.createTempFile(".write-test", null, dir);
            probe.delete();
        } catch (IOException | SecurityException e) {
            return "it can't be written to: " + e.getMessage();
        }
        return null;
    }

    /**
     * Turns the folder the system picker returned into a normal path, which is what the engine needs (git
     * works on real files). Only internal storage and SD cards are supported; cloud providers are not.
     */
    static String pathFromTree(Uri tree) {
        if (tree == null || !"com.android.externalstorage.documents".equals(tree.getAuthority())) {
            return null;
        }
        String id = DocumentsContract.getTreeDocumentId(tree); // e.g. "primary:Documents/Mirror" or "1A2B-3C4D:Mirror"
        int colon = id.indexOf(':');
        if (colon < 0) {
            return null;
        }
        String volume = id.substring(0, colon);
        String relative = id.substring(colon + 1);
        File base = "primary".equalsIgnoreCase(volume)
                ? Environment.getExternalStorageDirectory()
                : new File("/storage/" + volume);
        if (!base.exists()) {
            return null;
        }
        return (relative.isEmpty() ? base : new File(base, relative)).getAbsolutePath();
    }

    // ---------- moving data ----------

    /** True when the folder already holds Git Mirror data (a database), for example after a reinstall. */
    static boolean holdsData(File dir) {
        return new File(dir, "state/git-mirror.db").exists() || new File(dir, "git-mirror.db").exists();
    }

    /** True when `dir` lies somewhere inside `parent`. */
    static boolean isInside(File dir, File parent) {
        try {
            File inner = dir.getCanonicalFile();
            File outer = parent.getCanonicalFile();
            return !inner.equals(outer) && inner.toPath().startsWith(outer.toPath());
        } catch (IOException e) {
            return false;
        }
    }

    /**
     * Copies the data of one storage folder to another, except the sign-in token, which stays in the private folder.
     * The database goes last and only gets its name once it is complete: a copy that was cut off is therefore never
     * taken for usable data by {@link #holdsData}, and moving again starts over.
     */
    static void copyData(File from, File to) throws IOException {
        File[] children = from.listFiles();
        if (children == null) {
            throw new IOException("could not read " + from);
        }
        for (File child : children) {
            if (!child.getName().equals("token") && !child.getName().equals("state") && !child.getName().equals(DATABASE)) {
                copyTree(child, new File(to, child.getName()));
            }
        }
        File[] state = new File(from, "state").listFiles();
        if (state != null) {
            for (File child : state) {
                if (!child.getName().equals(DATABASE)) {
                    copyTree(child, new File(to, "state/" + child.getName()));
                }
            }
        }
        copyDatabase(new File(from, DATABASE), new File(to, DATABASE));
        copyDatabase(new File(from, "state/" + DATABASE), new File(to, "state/" + DATABASE));
    }

    private static void copyDatabase(File from, File to) throws IOException {
        if (!from.isFile()) {
            return;
        }
        File part = new File(to.getPath() + ".part");
        copyTree(from, part);
        if (!part.renameTo(to)) {
            throw new IOException("could not save " + to);
        }
    }

    static void copyTree(File from, File to) throws IOException {
        if (from.isDirectory()) {
            if (!to.isDirectory() && !to.mkdirs()) {
                throw new IOException("could not create " + to);
            }
            File[] children = from.listFiles();
            if (children != null) {
                for (File child : children) {
                    copyTree(child, new File(to, child.getName()));
                }
            }
        } else if (from.isFile()) {
            Files.copy(from.toPath(), to.toPath(), StandardCopyOption.REPLACE_EXISTING);
        }
    }

    /**
     * Deletes what a move left behind. The names in `keep` stay: the sign-in token (private folder) and the
     * backup folder, so backups the user saved are never removed by moving.
     */
    static void deleteContents(File dir, String... keep) {
        File[] children = dir.listFiles();
        if (children == null) {
            return;
        }
        for (File child : children) {
            if (java.util.Arrays.asList(keep).contains(child.getName())) {
                continue;
            }
            deleteTree(child);
        }
    }

    private static void deleteTree(File f) {
        File[] children = f.listFiles();
        if (children != null) {
            for (File child : children) {
                deleteTree(child);
            }
        }
        f.delete();
    }
}
