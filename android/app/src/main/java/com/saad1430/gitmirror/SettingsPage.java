package com.saad1430.gitmirror;

import android.content.ClipData;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.content.pm.PackageInfo;
import android.content.pm.PackageManager;
import android.net.Uri;
import android.os.SystemClock;
import android.transition.AutoTransition;
import android.transition.TransitionManager;
import android.view.LayoutInflater;
import android.view.View;
import android.view.ViewGroup;
import android.widget.ArrayAdapter;
import android.widget.AutoCompleteTextView;
import android.widget.ImageView;
import android.widget.TextView;

import androidx.activity.result.ActivityResultLauncher;
import androidx.activity.result.contract.ActivityResultContracts;
import androidx.appcompat.app.AlertDialog;
import androidx.core.content.FileProvider;
import androidx.core.widget.NestedScrollView;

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

/**
 * Account, schedule, appearance, mirror list gestures, background running, data (storage, backup, cache), updates,
 * this session (quit after the next check, shutdown) and troubleshooting. Every topic is a card that folds away;
 * the chips at the top jump to one.
 */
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
    private final View meteredParts;
    private final MaterialSwitch meteredCode;
    private final MaterialSwitch meteredReleases;
    private final MaterialSwitch meteredIssues;
    private final MaterialSwitch newPrivate;
    private final MaterialSwitch notifyFailures;
    private final TextInputEditText dstOwners;
    private final AutoCompleteTextView defaultOwner;
    private final MaterialSwitch skipStartupCheck;
    private final MaterialSwitch respectBattery;
    private final TextView meteredNow;
    private final MaterialButtonToggleGroup themeGroup;
    private final MaterialSwitch amoled;
    private final MaterialSwitch logToFile;
    private final TextView cacheInfo;
    private final View cacheClear;
    /** What the local copies take, as the engine last measured it. */
    private JSONObject cacheSizes;
    private final ActivityResultLauncher<String> saveBackup;
    private final ActivityResultLauncher<String[]> openBackup;
    private final ActivityResultLauncher<String> saveLog;
    private final MaterialSwitch updateCheck;
    private final MaterialSwitch updatePre;
    private final TextView updateStatus;
    private final MaterialButton updateDownload;
    private final MaterialButton updateNow;
    private JSONObject update;
    private final MaterialSwitch selfQuit;
    private final AutoCompleteTextView swipeRight;
    private final AutoCompleteTextView swipeLeft;
    private final NestedScrollView scroll;
    private final List<Section> sections = new ArrayList<>();
    private Section account;
    private Section checking;
    private Section appearance;
    private Section mirrorList;
    private Section data;
    private Section updates;
    private Section session;
    private Section help;
    /** When the user last flipped "quit after the next check": the engine's answer may still be the old one. */
    private long selfQuitTouched;
    private String cacheText = "";

    private static final String NO_LOG_FILE =
            "There is no log file yet. Turn on “Keep a log file”, and it fills up as Git Mirror works.";

    private static final int MOST_MINUTES = 1440;
    private final List<Integer> intervalValues = new ArrayList<>();
    /** The saved interval. */
    private int checkMinutes = 30;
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
        meteredParts = root.findViewById(R.id.metered_parts);
        meteredCode = root.findViewById(R.id.metered_code);
        meteredReleases = root.findViewById(R.id.metered_releases);
        meteredIssues = root.findViewById(R.id.metered_issues);
        newPrivate = root.findViewById(R.id.new_private);
        dstOwners = root.findViewById(R.id.dst_owners);
        defaultOwner = root.findViewById(R.id.default_owner);
        saveOnToggle(meteredCode, "metered_code");
        saveOnToggle(meteredReleases, "metered_releases");
        saveOnToggle(meteredIssues, "metered_issues");
        saveOnToggle(newPrivate, "new_private");
        notifyFailures = root.findViewById(R.id.notify_failures);
        saveOnToggle(notifyFailures, "notify_failures");
        dstOwners.setSaveEnabled(false);
        defaultOwner.setSaveEnabled(false);
        dstOwners.addTextChangedListener(new MainActivity.SimpleWatcher(text -> {
            if (!binding) {
                save(Native.args("dst_owners", text));
                showOwnerChoices(text);
            }
        }));
        defaultOwner.setOnItemClickListener((parent, view, position, id) ->
                save(Native.args("default_owner", position == 0 ? "" : (String) parent.getItemAtPosition(position))));
        respectBattery = root.findViewById(R.id.respect_battery_saver);
        meteredNow = root.findViewById(R.id.metered_now);
        themeGroup = root.findViewById(R.id.theme_group);
        amoled = root.findViewById(R.id.amoled);
        logToFile = root.findViewById(R.id.log_to_file);
        selfQuit = root.findViewById(R.id.self_quit);
        swipeRight = root.findViewById(R.id.swipe_right);
        swipeLeft = root.findViewById(R.id.swipe_left);
        scroll = (NestedScrollView) root;

        signIn.setOnClickListener(v -> activity.startSignIn());
        token.setOnClickListener(v -> activity.showTokenDialog());
        signOut.setOnClickListener(v -> activity.signOut());

        interval.setOnItemClickListener((parent, view, position, id) -> {
            if (!binding && position < intervalValues.size()) {
                save(Native.args("check_minutes", intervalValues.get(position)));
            } else if (!binding) {
                askInterval();
            }
        });
        skipMetered.setOnCheckedChangeListener((b, on) -> {
            meteredParts.setVisibility(on ? View.VISIBLE : View.GONE);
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

        root.findViewById(R.id.battery_settings).setOnClickListener(v -> activity.askToIgnoreBatteryOptimisation());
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
        com.google.android.material.materialswitch.MaterialSwitch devicesTab = root.findViewById(R.id.devices_tab);
        devicesTab.setChecked(activity.devicesInTab());
        devicesTab.setOnCheckedChangeListener((b, on) -> {
            activity.getSharedPreferences("ui", android.content.Context.MODE_PRIVATE).edit().putBoolean("devices_tab", on).apply();
            activity.applyDevicesTab();
        });
        updateHours = root.findViewById(R.id.update_hours);
        updateHours.setOnFocusChangeListener((v, focused) -> {
            if (!focused) {
                saveUpdateHours();
            }
        });
        updateHours.setOnEditorActionListener((v, action, event) -> {
            v.clearFocus();
            return false;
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
        for (View v : new View[] {skipMetered, skipStartupCheck, respectBattery, logToFile, amoled, updateCheck, updatePre, themeGroup, selfQuit,
                root.findViewById(R.id.theme_system), root.findViewById(R.id.theme_light), root.findViewById(R.id.theme_dark)}) {
            v.setSaveEnabled(false);
        }

        selfQuit.setOnCheckedChangeListener((b, on) -> {
            if (binding) {
                return;
            }
            selfQuitTouched = SystemClock.elapsedRealtime();
            activity.background(() -> Native.requestObject("self_quit", Native.args("on", on)), r -> {
                showSelfQuitSummary(r.optBoolean("armed"));
                activity.refresh();
            });
        });
        setUpSwipe(swipeRight, true);
        setUpSwipe(swipeLeft, false);
        setUpSections();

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
        cacheClear = root.findViewById(R.id.cache_clear);
        cacheClear.setOnClickListener(v -> chooseWhatToClear());

        ((TextView) root.findViewById(R.id.about)).setText("Git Mirror " + versionName());
    }

    // ---------- the folding sections ----------

    private SharedPreferences prefs() {
        return activity.getSharedPreferences("ui", Context.MODE_PRIVATE);
    }

    /** One card of the page: its top row (icon, name, a line saying what is set) and the body that folds away. */
    private final class Section {
        final String key;
        final View card;
        final View body;
        final ImageView chevron;
        final TextView summary;

        Section(String key, int cardId, int headId, int bodyId, String title, int icon, boolean openByDefault) {
            this.key = key;
            card = root.findViewById(cardId);
            View head = root.findViewById(headId);
            body = root.findViewById(bodyId);
            chevron = head.findViewById(R.id.section_chevron);
            summary = head.findViewById(R.id.section_summary);
            ((TextView) head.findViewById(R.id.section_title)).setText(title);
            ((ImageView) head.findViewById(R.id.section_icon)).setImageResource(icon);
            boolean open = prefs().getBoolean("settings_open_" + key, openByDefault);
            body.setVisibility(open ? View.VISIBLE : View.GONE);
            chevron.setRotation(open ? 180f : 0f);
            head.setOnClickListener(v -> setOpen(!isOpen()));
            sections.add(this);
        }

        boolean isOpen() {
            return body.getVisibility() == View.VISIBLE;
        }

        void setOpen(boolean open) {
            if (open == isOpen()) {
                return;
            }
            TransitionManager.beginDelayedTransition((ViewGroup) card.getParent(), new AutoTransition().setDuration(150));
            body.setVisibility(open ? View.VISIBLE : View.GONE);
            chevron.animate().rotation(open ? 180f : 0f).setDuration(150).start();
            prefs().edit().putBoolean("settings_open_" + key, open).apply();
        }

        void setSummary(String text) {
            summary.setText(text);
            summary.setVisibility(text == null || text.isEmpty() ? View.GONE : View.VISIBLE);
        }
    }

    private void setUpSections() {
        account = new Section("account", R.id.card_account, R.id.head_account, R.id.body_account, "GitHub account", R.drawable.ic_account, true);
        checking = new Section("checking", R.id.card_checking, R.id.head_checking, R.id.body_checking, "Checking for new releases", R.drawable.ic_schedule, true);
        appearance = new Section("appearance", R.id.card_appearance, R.id.head_appearance, R.id.body_appearance, "Appearance", R.drawable.ic_palette, false);
        mirrorList = new Section("list", R.id.card_list, R.id.head_list, R.id.body_list, "Mirror list", R.drawable.ic_swipe, false);
        Section background = new Section("background", R.id.card_background, R.id.head_background, R.id.body_background, "Running in the background", R.drawable.ic_battery, false);
        background.setSummary("Keeps checking with the screen off");
        data = new Section("data", R.id.card_data, R.id.head_data, R.id.body_data, "Storage, backup and cache", R.drawable.ic_storage, false);
        updates = new Section("updates", R.id.card_updates, R.id.head_updates, R.id.body_updates, "Updates", R.drawable.ic_update, false);
        session = new Section("session", R.id.card_session, R.id.head_session, R.id.body_session, "This session", R.drawable.ic_power, false);
        help = new Section("help", R.id.card_help, R.id.head_help, R.id.body_help, "Troubleshooting", R.drawable.ic_build, false);

        int[] chips = {R.id.jump_account, R.id.jump_checking, R.id.jump_appearance, R.id.jump_list, R.id.jump_background,
                R.id.jump_data, R.id.jump_updates, R.id.jump_session, R.id.jump_help};
        for (int i = 0; i < chips.length; i++) {
            Section target = sections.get(i);
            root.findViewById(chips[i]).setOnClickListener(v -> jumpTo(target));
        }
    }

    /** Opens a topic and scrolls it to the top of the page. */
    private void jumpTo(Section target) {
        target.setOpen(true);
        scroll.post(() -> scroll.smoothScrollTo(0, Math.max(0, target.card.getTop() - 8)));
    }

    private void setUpSwipe(AutoCompleteTextView view, boolean right) {
        view.setOnItemClickListener((parent, v, position, id) -> {
            if (binding || position >= SwipeAction.values().length) {
                return;
            }
            SwipeAction action = SwipeAction.values()[position];
            String key = right ? "swipe_right" : "swipe_left";
            activity.background(() -> Native.request("save_settings", Native.args(key, action.id)), x -> {
                if (right) {
                    GitMirrorApp.swipeRight = action.id;
                } else {
                    GitMirrorApp.swipeLeft = action.id;
                }
                showSwipeSummary();
            });
        });
    }

    private void showSwipeSummary() {
        mirrorList.setSummary("Swipe right: " + SwipeAction.of(GitMirrorApp.swipeRight).label
                + "\nSwipe left: " + SwipeAction.of(GitMirrorApp.swipeLeft).label);
    }

    private void showSelfQuitSummary(boolean armed) {
        session.setSummary(armed ? "Quits after the next check" : "Nothing planned. Shutdown is here too.");
    }

    private void saveOnToggle(MaterialSwitch toggle, String key) {
        toggle.setSaveEnabled(false);
        toggle.setOnCheckedChangeListener((b, on) -> {
            if (!binding) {
                save(Native.args(key, on));
            }
        });
    }

    private android.widget.EditText updateHours;

    /** Leaving the app doesn't take the focus away, so a number that was just typed is saved here. */
    void saveTyped() {
        if (updateHours.hasFocus()) {
            saveUpdateHours();
        }
    }

    void openUpdates() {
        jumpTo(updates);
    }

    private void saveUpdateHours() {
        try {
            int hours = Integer.parseInt(updateHours.getText().toString().trim());
            save(Native.args("update_hours", Math.max(1, Math.min(720, hours))));
        } catch (NumberFormatException ignored) {
            load(); // nothing usable was typed: show the saved value again
        }
    }

    /** "Other…" in the list of intervals: any number of minutes. */
    private void askInterval() {
        interval.setText(describe(checkMinutes), false); // until another one is saved
        View view = android.view.LayoutInflater.from(activity).inflate(R.layout.dialog_interval, null);
        TextView minutes = view.findViewById(R.id.interval_minutes);
        com.google.android.material.textfield.TextInputLayout layout = view.findViewById(R.id.interval_minutes_layout);
        minutes.setText(String.valueOf(checkMinutes));
        androidx.appcompat.app.AlertDialog box = new com.google.android.material.dialog.MaterialAlertDialogBuilder(activity)
                .setTitle("Check every")
                .setView(view)
                .setPositiveButton("Save", null)
                .setNegativeButton("Cancel", null)
                .show();
        // Set here and not above, so that the box stays open when the number can't be used
        box.getButton(android.content.DialogInterface.BUTTON_POSITIVE).setOnClickListener(v -> {
            int typed = wholeNumber(minutes.getText().toString());
            if (typed < 1 || typed > MOST_MINUTES) {
                layout.setError("Enter a number from 1 to " + MOST_MINUTES + ".");
                return;
            }
            box.dismiss();
            activity.background(() -> Native.requestObject("save_settings", Native.args("check_minutes", typed)), this::bind);
        });
        minutes.requestFocus();
    }

    /** 0 for anything that is not a number. */
    private static int wholeNumber(String text) {
        try {
            return Integer.parseInt(text.trim());
        } catch (NumberFormatException e) {
            return 0;
        }
    }

    private void showOwnerChoices(String raw) {
        List<String> choices = new ArrayList<>();
        choices.add("My account");
        choices.addAll(MainActivity.owners(raw));
        defaultOwner.setAdapter(new ArrayAdapter<>(activity, android.R.layout.simple_list_item_1, choices));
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
                activity.main.post(() -> {
                    cacheSizes = r;
                    cacheText = cacheText("all");
                    cacheInfo.setText("Local copies: " + cacheText + ". Git Mirror keeps a copy of each source repository, so a check only "
                            + "downloads what changed. Deleting them frees space and loses nothing: a mirror downloads its code again on its next check.");
                    showDataSummary();
                });
            } catch (Native.Failure ignored) {
                // the line just keeps its old text
            }
        }, "git-mirror-cache-size").start();
    }

    private String cacheText(String which) {
        JSONObject part = cacheSizes == null ? null : cacheSizes.optJSONObject(which);
        return part == null ? "0 B" : part.optString("text", "0 B");
    }

    private void chooseWhatToClear() {
        if (cacheSizes == null) {
            activity.message("Still measuring. Try again in a moment.");
            return;
        }
        String[] ids = {"all", "removed", "off"};
        CharSequence[] names = {"Everything (" + cacheText("all") + ")", "Removed mirrors and leftovers (" + cacheText("removed") + ")",
                "Mirrors that are turned off (" + cacheText("off") + ")"};
        new MaterialAlertDialogBuilder(activity)
                .setTitle("What should be cleared?")
                .setItems(names, (d, n) -> confirmClear(ids[n]))
                .setNegativeButton("Cancel", null)
                .show();
    }

    private void confirmClear(String which) {
        JSONObject part = cacheSizes.optJSONObject(which);
        if (part == null || part.optLong("bytes") == 0) {
            activity.message("Nothing to clear there.");
            return;
        }
        String text = which.equals("all") ? "Every mirror downloads its code again on its next check, which uses some data and time."
                : which.equals("removed") ? "These files are not used any more."
                : "If you turn one of these mirrors on again, it downloads its code again.";
        new MaterialAlertDialogBuilder(activity)
                .setTitle("Clear " + part.optString("text") + "?")
                .setMessage(text + " Nothing is deleted on GitHub.")
                .setPositiveButton("Clear", (d, w) -> clear(which))
                .setNegativeButton("Cancel", null)
                .show();
    }

    /** On a thread of its own, like measuring: deleting thousands of files can take a while. */
    private void clear(String which) {
        cacheClear.setEnabled(false);
        cacheInfo.setText("Clearing…");
        new Thread(() -> {
            String result;
            try {
                result = Native.requestObject("clear_cache", Native.args("which", which)).optString("text");
            } catch (Native.Failure f) {
                result = f.getMessage();
            }
            String text = result;
            activity.main.post(() -> {
                cacheClear.setEnabled(true);
                activity.message(text);
                loadCacheSize();
            });
        }, "git-mirror-cache-clear").start();
    }

    private void showDataSummary() {
        boolean custom = StorageLocation.usesCustomFolder(activity);
        data.setSummary((custom ? "Your own folder" : "App's own storage") + (cacheText.isEmpty() ? "" : " · cache " + cacheText));
    }

    private void bind(JSONObject s) {
        binding = true;
        GitMirrorApp.remember(s);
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
        labels.add("Other…"); // has no value of its own: it asks for one
        checkMinutes = minutes;
        interval.setAdapter(new ArrayAdapter<>(activity, android.R.layout.simple_list_item_1, labels));
        interval.setText(describe(minutes), false);

        skipMetered.setChecked(s.optBoolean("skip_metered"));
        skipStartupCheck.setChecked(s.optBoolean("skip_startup_check"));
        meteredParts.setVisibility(s.optBoolean("skip_metered") ? View.VISIBLE : View.GONE);
        meteredCode.setChecked(s.optBoolean("metered_code"));
        meteredReleases.setChecked(s.optBoolean("metered_releases"));
        meteredIssues.setChecked(s.optBoolean("metered_issues"));
        notifyFailures.setChecked(s.optBoolean("notify_failures", true));
        newPrivate.setChecked(s.optBoolean("new_private"));
        dstOwners.setText(s.optString("dst_owners"));
        showOwnerChoices(s.optString("dst_owners"));
        String owner = s.optString("default_owner");
        defaultOwner.setText(owner.isEmpty() ? "My account" : owner, false);
        respectBattery.setChecked(s.optBoolean("respect_battery_saver"));
        logToFile.setChecked(s.optBoolean("log_to_file"));
        amoled.setChecked(s.optBoolean("amoled"));
        updateCheck.setChecked(s.optBoolean("update_check", true));
        updatePre.setChecked(s.optBoolean("update_prerelease"));
        updateHours.setText(String.valueOf(s.optInt("update_hours", 24)));
        String theme = s.optString("theme", "system");
        themeGroup.check(theme.equals("light") ? R.id.theme_light : theme.equals("dark") ? R.id.theme_dark : R.id.theme_system);

        // The dropdowns are given their list again each time: a list that was narrowed by the chosen text stays narrow
        swipeRight.setAdapter(new ArrayAdapter<>(activity, android.R.layout.simple_list_item_1, SwipeAction.labels()));
        swipeLeft.setAdapter(new ArrayAdapter<>(activity, android.R.layout.simple_list_item_1, SwipeAction.labels()));
        swipeRight.setText(SwipeAction.of(GitMirrorApp.swipeRight).label, false);
        swipeLeft.setText(SwipeAction.of(GitMirrorApp.swipeLeft).label, false);
        binding = false;

        checking.setSummary("Every " + describe(minutes) + (s.optBoolean("skip_metered") || s.optBoolean("respect_battery_saver")
                ? " · holds back on metered data or battery saver" : ""));
        appearance.setSummary((theme.equals("light") ? "Light" : theme.equals("dark") ? "Dark" : "Follows the system")
                + (s.optBoolean("amoled") ? " · pure black" : ""));
        showSwipeSummary();
        showDataSummary();
        help.setSummary(s.optBoolean("log_to_file") ? "Keeping a log file" : "Log file off");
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

        this.account.setSummary(accountStatus.getText().toString());

        JSONObject quit = s.optJSONObject("self_quit");
        boolean armed = quit != null && quit.optBoolean("armed");
        if (selfQuit.isChecked() != armed && SystemClock.elapsedRealtime() - selfQuitTouched > 2500) {
            binding = true; // showing what the engine says is not a tap
            selfQuit.setChecked(armed);
            binding = false;
        }
        showSelfQuitSummary(armed);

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

        updates.setSummary("Version " + s.optString("version") + (version != null ? " · " + version + " is available"
                : error != null ? " · could not check" : checked != null ? " · up to date" : ""));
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
        if (updateCheck.isChecked() && !MirrorService.canAnnounceUpdates(activity)) {
            updateStatus.append("\nNotifications are turned off for Git Mirror in Android's settings, so new versions are only shown in the app.");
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
