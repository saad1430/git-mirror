package com.saad1430.gitmirror;

import android.content.Intent;
import android.content.pm.PackageInfo;
import android.content.pm.PackageManager;
import android.provider.Settings;
import android.view.LayoutInflater;
import android.view.View;
import android.widget.ArrayAdapter;
import android.widget.AutoCompleteTextView;
import android.widget.TextView;

import androidx.appcompat.app.AlertDialog;

import com.google.android.material.button.MaterialButtonToggleGroup;
import com.google.android.material.dialog.MaterialAlertDialogBuilder;
import com.google.android.material.materialswitch.MaterialSwitch;
import com.google.android.material.textfield.TextInputEditText;
import com.google.android.material.textfield.TextInputLayout;

import org.json.JSONObject;

import java.util.ArrayList;
import java.util.List;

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
    private final TextView meteredNow;
    private final MaterialButtonToggleGroup themeGroup;
    private final MaterialSwitch logToFile;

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
        meteredNow = root.findViewById(R.id.metered_now);
        themeGroup = root.findViewById(R.id.theme_group);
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
        root.findViewById(R.id.backup_share).setOnClickListener(v -> activity.background(
                () -> (String) Native.request("export"),
                text -> activity.share("Git-Mirror backup", text)));
        root.findViewById(R.id.backup_import).setOnClickListener(v -> showImport());
        root.findViewById(R.id.quit).setOnClickListener(v -> activity.confirmQuit());

        ((TextView) root.findViewById(R.id.about)).setText("Git-Mirror " + versionName());
    }

    /** Fills the controls from the saved settings. */
    void load() {
        activity.background(() -> Native.requestObject("settings"), this::bind);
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
        logToFile.setChecked(s.optBoolean("log_to_file"));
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

    private String versionName() {
        try {
            PackageInfo info = activity.getPackageManager().getPackageInfo(activity.getPackageName(), 0);
            return info.versionName;
        } catch (PackageManager.NameNotFoundException e) {
            return "";
        }
    }
}
