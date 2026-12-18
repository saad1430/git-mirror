package com.saad1430.gitmirror;

import android.content.ClipData;
import android.content.Intent;
import android.content.pm.PackageInfo;
import android.content.pm.PackageManager;
import android.net.Uri;
import android.provider.Settings;
import android.view.LayoutInflater;
import android.view.View;
import android.widget.ArrayAdapter;
import android.widget.AutoCompleteTextView;
import android.widget.TextView;

import androidx.activity.result.ActivityResultLauncher;
import androidx.activity.result.contract.ActivityResultContracts;
import androidx.appcompat.app.AlertDialog;
import androidx.core.content.FileProvider;

import com.google.android.material.button.MaterialButton;
import com.google.android.material.button.MaterialButtonToggleGroup;
import com.google.android.material.dialog.MaterialAlertDialogBuilder;
import com.google.android.material.materialswitch.MaterialSwitch;
import com.google.android.material.textfield.TextInputEditText;
import com.google.android.material.textfield.TextInputLayout;

import org.json.JSONObject;

import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileInputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;
import java.text.SimpleDateFormat;
import java.util.ArrayList;
import java.util.Date;
import java.util.List;
import java.util.Locale;

/** Account, schedule, appearance, background running, backups, troubleshooting and the kill switch. */
final class SettingsPage {
    private static final int[] MINUTES = {5, 15, 30, 60, 120, 360, 720, 1440};

    final View root;
    private final MainActivity activity;
    private final TextView accountStatus;
    private final TextView accountDetail;
    private final View signIn;
    private final TextView token;
    private final View signOut;
    private final AutoCompleteTextView interval;
    private final MaterialSwitch skipMetered;
    private final MaterialSwitch skipStartupCheck;
    private final MaterialSwitch respectBattery;
    private final TextView meteredNow;
    private final MaterialButtonToggleGroup themeGroup;
    private final MaterialSwitch amoled;
    private final MaterialSwitch logToFile;
    private final TextView cacheInfo;
    private final ActivityResultLauncher<String> saveBackup;
    private final ActivityResultLauncher<String[]> openBackup;
    private final ActivityResultLauncher<String> saveLog;
    private final MaterialSwitch updateCheck;
    private final MaterialSwitch updatePre;
    private final TextView updateStatus;
    private final MaterialButton updateDownload;
    private final MaterialButton updateNow;
    private JSONObject update;

    private static final String NO_LOG_FILE =
            "There is no log file yet. Turn on “Keep a log file”, and it fills up as Git Mirror works.";

    private final List<Integer> intervalValues = new ArrayList<>();
    /** True while the controls are being filled in from saved settings, so that doesn't count as a change. */
    private boolean binding;

    SettingsPage(MainActivity activity, View root) {
        this.activity = activity;
        this.root = root;
        accountStatus = root.findViewById(R.id.account_status);
        accountDetail = root.findViewById(R.id.account_detail);
        signIn = root.findViewById(R.id.account_sign_in);
        token = root.findViewById(R.id.account_token);
        signOut = root.findViewById(R.id.account_sign_out);
        interval = root.findViewById(R.id.interval);
        skipMetered = root.findViewById(R.id.skip_metered);
        skipStartupCheck = root.findViewById(R.id.skip_startup_check);
        respectBattery = root.findViewById(R.id.respect_battery_saver);
        meteredNow = root.findViewById(R.id.metered_now);
        themeGroup = root.findViewById(R.id.theme_group);
        amoled = root.findViewById(R.id.amoled);
        logToFile = root.findViewById(R.id.log_to_file);

        signIn.setOnClickListener(v -> activity.startSignIn());
        token.setOnClickListener(v -> activity.showTokenDialog());
        signOut.setOnClickListener(v -> activity.signOut());

        interval.setOnItemClickListener((parent, view, position, id) -> {
            if (!binding && position < intervalValues.size()) {
                save(Native.args("check_minutes", intervalValues.get(position)));
            }
        });
        skipMetered.setOnCheckedChangeListener((b, on) -> {
            if (!binding) {
                save(Native.args("skip_metered", on));
            }
        });
        respectBattery.setOnCheckedChangeListener((b, on) -> {
            if (!binding) {
                save(Native.args("respect_battery_saver", on));
            }
        });
        skipStartupCheck.setOnCheckedChangeListener((b, on) -> {
            if (!binding) {
                save(Native.args("skip_startup_check", on));
            }
        });
        logToFile.setOnCheckedChangeListener((b, on) -> {
            if (!binding) {
                save(Native.args("log_to_file", on));
            }
        });
        themeGroup.addOnButtonCheckedListener((group, checkedId, isChecked) -> {
            if (binding || !isChecked) {
                return;
            }
            String theme = checkedId == R.id.theme_light ? "light" : checkedId == R.id.theme_dark ? "dark" : "system";
            activity.background(() -> Native.request("save_settings", Native.args("theme", theme)),
                    v -> GitMirrorApp.applyTheme(theme));
        });

        root.findViewById(R.id.battery_settings).setOnClickListener(v -> {
            try {
                activity.startActivity(new Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS));
            } catch (Exception e) {
                activity.startActivity(new Intent(Settings.ACTION_SETTINGS));
            }
        });
        updateCheck = root.findViewById(R.id.update_check);
        updatePre = root.findViewById(R.id.update_prerelease);
        updateStatus = root.findViewById(R.id.update_status);
        updateDownload = root.findViewById(R.id.update_download);
        updateNow = root.findViewById(R.id.update_now);
        updateCheck.setOnCheckedChangeListener((b, on) -> {
            if (!binding) {
                save(Native.args("update_check", on));
            }
        });
        updatePre.setOnCheckedChangeListener((b, on) -> {
            if (!binding) {
                activity.background(() -> Native.request("save_settings", Native.args("update_prerelease", on)),
                        v -> activity.checkForUpdate());
            }
        });
        updateNow.setOnClickListener(v -> activity.checkForUpdate());
        root.findViewById(R.id.update_notes).setOnClickListener(v -> activity.openUrl(MainActivity.RELEASES_PAGE));
        updateDownload.setOnClickListener(v -> {
            if (update != null) {
                activity.updateAction(update);
            }
        });

        amoled.setOnCheckedChangeListener((b, on) -> {
            // Nothing to do (and no reason to rebuild the screen) when the value is what is already applied
            if (binding || on == GitMirrorApp.amoled) {
                return;
            }
            activity.background(() -> Native.request("save_settings", Native.args("amoled", on)), v -> {
                GitMirrorApp.amoled = on;
                activity.recreate();
            });
        });

        // Every control here is filled in from the saved settings (see bind). Android must not also restore their
        // old on/off state when the screen is rebuilt: it does that after bind has finished its work, and it
        // looks like a tap to the listeners. For the AMOLED switch a tap means "rebuild the screen", so after
        // turning it on the restored "on" rebuilt the screen again, and again, until the app was restarted.
        for (View v : new View[] {skipMetered, skipStartupCheck, respectBattery, logToFile, amoled, updateCheck, updatePre, themeGroup,
                root.findViewById(R.id.theme_system), root.findViewById(R.id.theme_light), root.findViewById(R.id.theme_dark)}) {
            v.setSaveEnabled(false);
        }

        saveBackup = activity.registerForActivityResult(
                new ActivityResultContracts.CreateDocument("application/json"), this::writeBackup);
        openBackup = activity.registerForActivityResult(
                new ActivityResultContracts.OpenDocument(), this::readBackup);
        saveLog = activity.registerForActivityResult(
                new ActivityResultContracts.CreateDocument("text/plain"), this::writeLog);

        MaterialButton backupSave = root.findViewById(R.id.backup_save);
        backupSave.setText(StorageLocation.usesCustomFolder(activity) ? "Save to backup folder" : "Save JSON file");
        backupSave.setOnClickListener(v -> {
            if (StorageLocation.usesCustomFolder(activity)) {
                saveBackupToFolder();
            } else {
                saveBackup.launch("git-mirror-backup-" + today() + ".json");
            }
        });

        // Storage
        TextView storagePath = root.findViewById(R.id.storage_path);
        MaterialButton storageDefault = root.findViewById(R.id.storage_default);
        boolean custom = StorageLocation.usesCustomFolder(activity);
        storagePath.setText(custom
                ? StorageLocation.active(activity).getAbsolutePath()
                : "App's own storage (the default)");
        storageDefault.setEnabled(custom);
        root.findViewById(R.id.storage_change).setOnClickListener(v -> activity.storageSetup.chooseFolder());
        storageDefault.setOnClickListener(v -> activity.storageSetup.useDefault());
        root.findViewById(R.id.backup_open).setOnClickListener(v ->
                openBackup.launch(new String[] {"application/json", "text/*", "application/octet-stream"}));
        root.findViewById(R.id.backup_share).setOnClickListener(v -> activity.background(
                () -> (String) Native.request("export"),
                text -> activity.share("Git Mirror backup", text)));
        root.findViewById(R.id.backup_import).setOnClickListener(v -> showImport());
        root.findViewById(R.id.log_save).setOnClickListener(v -> {
            if (logFiles().isEmpty()) {
                activity.message(NO_LOG_FILE);
            } else {
                saveLog.launch("git-mirror-log-" + today() + ".txt");
            }
        });
        root.findViewById(R.id.log_share_file).setOnClickListener(v -> shareLogFile());
        root.findViewById(R.id.quit).setOnClickListener(v -> activity.confirmQuit());
        cacheInfo = root.findViewById(R.id.cache_info);
        root.findViewById(R.id.cache_clear).setOnClickListener(v -> new MaterialAlertDialogBuilder(activity)
                .setTitle("Clear the cache?")
                .setMessage("This deletes Git Mirror's local copies of your source repositories. Nothing is lost: every mirror "
                        + "downloads its code again on its next check, which uses some data and time.")
                .setPositiveButton("Clear cache", (d, w) -> activity.background(
                        () -> Native.requestObject("clear_cache"),
                        r -> {
                            activity.message("Cache cleared (" + r.optString("text", "0 B") + " freed).");
                            loadCacheSize();
                        }))
                .setNegativeButton("Cancel", null)
                .show());

        ((TextView) root.findViewById(R.id.about)).setText("Git Mirror " + versionName());
    }

    /** Fills the controls from the saved settings. */
    void load() {
        activity.background(() -> Native.requestObject("settings"), this::bind);
        loadCacheSize();
    }

    /**
     * Measuring the cache walks every file in it, which can take seconds. It runs on a thread of its own: on the
     * shared request thread it held up the status polling, so the whole screen looked stuck (or signed out)
     * for as long as the walk took.
     */
    private void loadCacheSize() {
        new Thread(() -> {
            try {
                JSONObject r = Native.requestObject("cache_size");
                activity.main.post(() -> cacheInfo.setText(
                        "Cache: " + r.optString("text", "0 B") + ". Git Mirror keeps a local copy of each source repository so a check "
                                + "only downloads what changed. Clearing it frees the space; every mirror downloads its code again on its next check."));
            } catch (Native.Failure ignored) {
                // the line just keeps its old text
            }
        }, "git-mirror-cache-size").start();
    }

    private void bind(JSONObject s) {
        binding = true;
        int minutes = s.optInt("check_minutes", 30);
        intervalValues.clear();
        List<String> labels = new ArrayList<>();
        boolean known = false;
        for (int m : MINUTES) {
            known |= m == minutes;
        }
        if (!known) {
            intervalValues.add(minutes);
            labels.add(describe(minutes));
        }
        for (int m : MINUTES) {
            intervalValues.add(m);
            labels.add(describe(m));
        }
        interval.setAdapter(new ArrayAdapter<>(activity, android.R.layout.simple_list_item_1, labels));
        interval.setText(describe(minutes), false);

        skipMetered.setChecked(s.optBoolean("skip_metered"));
        skipStartupCheck.setChecked(s.optBoolean("skip_startup_check"));
        respectBattery.setChecked(s.optBoolean("respect_battery_saver"));
        logToFile.setChecked(s.optBoolean("log_to_file"));
        amoled.setChecked(s.optBoolean("amoled"));
        updateCheck.setChecked(s.optBoolean("update_check", true));
        updatePre.setChecked(s.optBoolean("update_prerelease"));
        String theme = s.optString("theme", "system");
        themeGroup.check(theme.equals("light") ? R.id.theme_light : theme.equals("dark") ? R.id.theme_dark : R.id.theme_system);
        binding = false;
    }

    private void save(JSONObject changes) {
        activity.background(() -> Native.request("save_settings", changes), v -> {});
    }

    private static String describe(int minutes) {
        if (minutes % 1440 == 0) {
            return minutes == 1440 ? "24 hours" : (minutes / 1440) + " days";
        }
        if (minutes % 60 == 0) {
            return minutes == 60 ? "1 hour" : (minutes / 60) + " hours";
        }
        return minutes == 1 ? "1 minute" : minutes + " minutes";
    }

    /** Called with every state update, whatever page is showing. */
    void updateAccount(JSONObject s) {
        boolean tokenSet = s.optBoolean("token_set");
        String account = s.optString("account", "none");
        String login = MainActivity.optString(s, "login");
        String message = MainActivity.optString(s, "account_message");
        boolean signInAvailable = s.optBoolean("sign_in_available");

        if (!tokenSet) {
            accountStatus.setText("Not connected");
        } else if (account.equals("checking")) {
            accountStatus.setText("Checking with GitHub…");
        } else if (account.equals("ok")) {
            accountStatus.setText(login != null ? "Signed in as @" + login : "Connected");
        } else if (account.equals("bad")) {
            accountStatus.setText("GitHub didn't accept the sign-in");
        } else {
            accountStatus.setText("Connected");
        }
        accountDetail.setText(message);
        accountDetail.setVisibility(tokenSet && message != null ? View.VISIBLE : View.GONE);

        boolean needsConnect = !tokenSet || account.equals("bad");
        signIn.setVisibility(needsConnect && signInAvailable ? View.VISIBLE : View.GONE);
        token.setVisibility(needsConnect ? View.VISIBLE : View.GONE);
        token.setText(signInAvailable ? "Use a personal access token instead" : "Connect with a personal access token");
        signOut.setVisibility(tokenSet ? View.VISIBLE : View.GONE);

        meteredNow.setText(s.optBoolean("metered")
                ? "Right now you're on a metered connection."
                : "Right now you're on an unmetered connection.");

        showUpdate(s);
    }

    private void showUpdate(JSONObject s) {
        ((TextView) root.findViewById(R.id.update_version)).setText("You have version " + s.optString("version"));
        update = s.optJSONObject("update");
        boolean checking = s.optBoolean("update_checking");
        String checked = MainActivity.optString(s, "update_checked");
        String error = MainActivity.optString(s, "update_error");
        String version = update == null ? null : MainActivity.optString(update, "version");

        updateNow.setEnabled(!checking);
        updateNow.setText(checking ? "Checking…" : "Check for updates");
        if (version != null) {
            boolean pre = update.optBoolean("prerelease");
            String published = MainActivity.optString(update, "published");
            updateStatus.setText("Git Mirror " + version + (pre ? " (pre-release)" : "") + " is available"
                    + (published != null ? ", released " + published : "") + ".");
            updateDownload.setVisibility(View.VISIBLE);
            updateDownload.setEnabled(true);
            if (update.isNull("download")) {
                updateDownload.setText("Open the release page");
            } else {
                switch (ApkUpdater.state(activity, version)) {
                    case DOWNLOADING:
                        updateDownload.setText("Downloading… " + Math.max(0, ApkUpdater.percent()) + "%");
                        updateDownload.setEnabled(false);
                        break;
                    case READY:
                        updateDownload.setText("Install " + version);
                        break;
                    case FAILED:
                        updateDownload.setText("Retry download");
                        break;
                    default:
                        updateDownload.setText("Update to " + version);
                }
            }
        } else {
            updateDownload.setVisibility(View.GONE);
            if (error != null) {
                updateStatus.setText("Could not check" + (checked != null ? " at " + checked : "") + ": " + error);
            } else if (checked != null) {
                updateStatus.setText("You have the newest version (checked at " + checked + ").");
            } else {
                updateStatus.setText(checking ? "Checking…" : "Not checked yet.");
            }
        }
    }

    private void showImport() {
        View view = LayoutInflater.from(activity).inflate(R.layout.dialog_import, null);
        TextInputLayout layout = view.findViewById(R.id.import_layout);
        TextInputEditText input = view.findViewById(R.id.import_text);
        view.findViewById(R.id.import_paste).setOnClickListener(v -> {
            String text = activity.clipboardText();
            if (text == null || text.trim().isEmpty()) {
                layout.setError("The clipboard is empty.");
            } else {
                input.setText(text);
                layout.setError(null);
            }
        });
        AlertDialog dialog = new MaterialAlertDialogBuilder(activity)
                .setTitle("Import a backup")
                .setView(view)
                .setPositiveButton("Next", null)
                .setNegativeButton("Cancel", null)
                .show();
        dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(v -> {
            String text = MainActivity.text(input);
            if (text.isEmpty()) {
                layout.setError("Paste a backup first.");
                return;
            }
            activity.background(() -> Native.requestObject("import_preview", Native.args("text", text)), preview -> {
                dialog.dismiss();
                confirmImport(text, preview);
            }, layout::setError);
        });
    }

    private void confirmImport(String text, JSONObject preview) {
        int count = preview.optInt("mirrors");
        int skipped = preview.optInt("skipped");
        String msg = "The backup has " + count + (count == 1 ? " mirror" : " mirrors") + " and your settings."
                + (skipped > 0 ? " " + skipped + " entries were skipped because they were not valid." : "")
                + "\n\nMerge keeps what you have and adds the new ones. Replace swaps your whole list for the backup.";
        new MaterialAlertDialogBuilder(activity)
                .setTitle("Import " + count + (count == 1 ? " mirror?" : " mirrors?"))
                .setMessage(msg)
                .setPositiveButton("Merge", (d, w) -> runImport(text, false))
                .setNeutralButton("Replace", (d, w) -> runImport(text, true))
                .setNegativeButton("Cancel", null)
                .show();
    }

    private void runImport(String text, boolean replace) {
        activity.background(() -> (String) Native.request("import", Native.args("text", text, "replace", replace)), message -> {
            activity.message(message);
            activity.refresh();
            activity.background(() -> Native.requestObject("settings"), s -> {
                bind(s);
                GitMirrorApp.applyTheme(s.optString("theme", "system"));
            });
        });
    }

    // ---------- files ----------

    private static String today() {
        return new SimpleDateFormat("yyyy-MM-dd", Locale.US).format(new Date());
    }

    private void writeBackup(Uri uri) {
        if (uri == null) {
            return; // the user backed out of the file picker
        }
        activity.background(() -> {
            String text = (String) Native.request("export");
            writeText(uri, text);
            return null;
        }, v -> activity.message("Backup saved."));
    }

    /** With a storage folder chosen, backups go straight into its backup folder, one file per backup. */
    private void saveBackupToFolder() {
        activity.background(() -> {
            String text = (String) Native.request("export");
            File dir = new File(StorageLocation.active(activity), "backup");
            if (!dir.isDirectory() && !dir.mkdirs()) {
                throw new Native.Failure("Could not create the backup folder " + dir.getAbsolutePath());
            }
            String stamp = new SimpleDateFormat("yyyy-MM-dd_HH-mm-ss", Locale.US).format(new Date());
            File file = new File(dir, "git-mirror-backup-" + stamp + ".json");
            try (OutputStream out = new java.io.FileOutputStream(file)) {
                out.write(text.getBytes(StandardCharsets.UTF_8));
            } catch (IOException e) {
                throw new Native.Failure("Could not save the backup: " + e.getMessage());
            }
            return file;
        }, file -> activity.message("Backup saved to " + file.getAbsolutePath()));
    }

    private void readBackup(Uri uri) {
        if (uri == null) {
            return;
        }
        activity.background(() -> {
            String text = readText(uri);
            return new Object[] {text, Native.requestObject("import_preview", Native.args("text", text))};
        }, r -> confirmImport((String) r[0], (JSONObject) r[1]));
    }

    /** The log file and, when it has been rotated, the previous one: oldest first. */
    private List<File> logFiles() {
        File dir = new File(StorageLocation.active(activity), "logs");
        List<File> files = new ArrayList<>();
        for (String name : new String[] {"git-mirror.old.log", "git-mirror.log"}) {
            File f = new File(dir, name);
            if (f.isFile() && f.length() > 0) {
                files.add(f);
            }
        }
        return files;
    }

    private void writeLog(Uri uri) {
        if (uri == null) {
            return;
        }
        List<File> files = logFiles();
        activity.background(() -> {
            try (OutputStream out = activity.getContentResolver().openOutputStream(uri, "wt")) {
                if (out == null) {
                    throw new Native.Failure("Could not open the file you picked.");
                }
                byte[] buf = new byte[64 * 1024];
                for (File f : files) {
                    try (InputStream in = new FileInputStream(f)) {
                        for (int n; (n = in.read(buf)) > 0; ) {
                            out.write(buf, 0, n);
                        }
                    }
                }
            } catch (IOException e) {
                throw new Native.Failure("Could not save the log: " + e.getMessage());
            }
            return null;
        }, v -> activity.message("Log file saved."));
    }

    private void shareLogFile() {
        List<File> files = logFiles();
        if (files.isEmpty()) {
            activity.message(NO_LOG_FILE);
            return;
        }
        File newest = files.get(files.size() - 1);
        Uri uri = FileProvider.getUriForFile(activity, activity.getPackageName() + ".files", newest);
        Intent send = new Intent(Intent.ACTION_SEND)
                .setType("text/plain")
                .putExtra(Intent.EXTRA_SUBJECT, "Git Mirror log")
                .putExtra(Intent.EXTRA_STREAM, uri)
                .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
        send.setClipData(ClipData.newRawUri("Git Mirror log", uri));
        activity.startActivity(Intent.createChooser(send, "Share the log file"));
    }

    private void writeText(Uri uri, String text) throws Native.Failure {
        try (OutputStream out = activity.getContentResolver().openOutputStream(uri, "wt")) {
            if (out == null) {
                throw new Native.Failure("Could not open the file you picked.");
            }
            out.write(text.getBytes(StandardCharsets.UTF_8));
        } catch (IOException e) {
            throw new Native.Failure("Could not save the file: " + e.getMessage());
        }
    }

    private String readText(Uri uri) throws Native.Failure {
        try (InputStream in = activity.getContentResolver().openInputStream(uri)) {
            if (in == null) {
                throw new Native.Failure("Could not open the file you picked.");
            }
            ByteArrayOutputStream out = new ByteArrayOutputStream();
            byte[] buf = new byte[16 * 1024];
            for (int n; (n = in.read(buf)) > 0; ) {
                out.write(buf, 0, n);
                if (out.size() > 10 * 1024 * 1024) {
                    throw new Native.Failure("That file is too big to be a Git Mirror backup.");
                }
            }
            return out.toString("UTF-8");
        } catch (IOException e) {
            throw new Native.Failure("Could not read the file: " + e.getMessage());
        }
    }

    private String versionName() {
        try {
            PackageInfo info = activity.getPackageManager().getPackageInfo(activity.getPackageName(), 0);
            return info.versionName;
        } catch (PackageManager.NameNotFoundException e) {
            return "";
        }
    }
}
