package com.saad1430.gitmirror;

import android.text.InputType;
import android.view.View;
import android.widget.Button;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;

import androidx.appcompat.app.AlertDialog;

import com.google.android.material.checkbox.MaterialCheckBox;
import com.google.android.material.dialog.MaterialAlertDialogBuilder;

import org.json.JSONArray;
import org.json.JSONObject;

import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/** "Other devices": share this phone, or connect to another device and control it. */
final class LanDialog {
    private final MainActivity activity;
    private final LinearLayout box;
    /** Network requests can take seconds, so they don't share the thread that reads the app's state. */
    private final ExecutorService network = Executors.newSingleThreadExecutor();
    private String message = "";
    private JSONObject remote;

    private interface Job {
        void run() throws Native.Failure;
    }

    private LanDialog(MainActivity activity) {
        this.activity = activity;
        box = new LinearLayout(activity);
        box.setOrientation(LinearLayout.VERTICAL);
        int pad = Math.round(20 * activity.getResources().getDisplayMetrics().density);
        box.setPadding(pad, pad / 2, pad, pad / 2);
    }

    static void show(MainActivity activity) {
        LanDialog d = new LanDialog(activity);
        ScrollView scroll = new ScrollView(activity);
        scroll.addView(d.box);
        AlertDialog dialog = new MaterialAlertDialogBuilder(activity)
                .setTitle("Other devices")
                .setView(scroll)
                .setPositiveButton("Close", null)
                .create();
        dialog.setOnDismissListener(x -> d.network.shutdown());
        dialog.show();
        d.run(() -> { });
    }

    /** Runs a job off the screen's thread, then reads what there is to show and draws it again. */
    private void run(Job job) {
        if (network.isShutdown()) {
            return;
        }
        network.execute(() -> {
            String problem = null;
            JSONObject info = null;
            JSONObject state = null;
            try {
                job.run();
            } catch (Native.Failure f) {
                problem = f.getMessage();
            }
            try {
                info = Native.requestObject("lan_info");
                if (info.optBoolean("paired")) {
                    state = Native.requestObject("lan_remote", Native.args("method", "state", "args", new JSONObject()));
                }
            } catch (Native.Failure f) {
                problem = problem == null ? f.getMessage() : problem;
            }
            String text = problem;
            JSONObject i = info;
            JSONObject s = state;
            activity.runOnUiThread(() -> {
                message = text == null ? "" : text;
                remote = s;
                if (i != null && !network.isShutdown()) {
                    draw(i);
                }
            });
        });
    }

    private void command(String method, Object... args) {
        run(() -> Native.request("lan_remote", Native.args("method", method, "args", Native.args(args))));
    }

    private void draw(JSONObject info) {
        box.removeAllViews();
        boolean sharing = info.optBoolean("sharing");
        check("Share this device", sharing, on -> run(() -> Native.request("lan_share", Native.args("on", on))));
        if (sharing) {
            TextView code = text("Pairing code: " + info.optString("code") + "\nAddress: " + info.optString("address", "unknown"));
            code.setTextIsSelectable(true);
            button("New code", () -> run(() -> Native.request("lan_new_code")));
        }
        if (!info.isNull("error")) {
            text(info.optString("error"));
        }
        if (!info.optBoolean("paired")) {
            text("\nConnect to another device");
            EditText code = input("Pairing code");
            EditText address = input("Address (only if not found)");
            button("Connect and sync", () -> {
                String c = code.getText().toString();
                String a = address.getText().toString();
                run(() -> Native.request("lan_pair", Native.args("code", c, "address", a)));
            });
        } else {
            text("\n" + info.optString("last"));
            check("Sync automatically", info.optBoolean("auto"), on -> run(() -> Native.request("lan_auto", Native.args("on", on))));
            button("Sync now", () -> run(() -> Native.request("lan_sync")));
            button("Disconnect", () -> run(() -> Native.request("lan_unpair")));
            button("Refresh", () -> run(() -> { }));
            drawRemote();
        }
        if (!message.isEmpty()) {
            text(message);
        }
    }

    private void drawRemote() {
        if (remote == null) {
            return;
        }
        if (remote.optBoolean("busy")) {
            button("Stop its check", () -> command("stop"));
        } else {
            button("Check all on that device", () -> command("check"));
        }
        JSONArray mirrors = remote.optJSONArray("mirrors");
        for (int i = 0; mirrors != null && i < mirrors.length(); i++) {
            JSONObject m = mirrors.optJSONObject(i);
            String dst = m.optString("dst");
            check(dst, m.optBoolean("enabled"), on -> command("set_enabled", "dst", dst, "on", on));
            text(m.optString("status"));
            button("Check now", () -> command("check", "dst", dst));
        }
    }

    private TextView text(String value) {
        TextView v = new TextView(activity);
        v.setText(value);
        box.addView(v);
        return v;
    }

    private EditText input(String hint) {
        EditText v = new EditText(activity);
        v.setHint(hint);
        v.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        box.addView(v);
        return v;
    }

    private void button(String label, Runnable action) {
        Button v = new Button(activity);
        v.setText(label);
        v.setOnClickListener((View x) -> action.run());
        box.addView(v);
    }

    private void check(String label, boolean on, java.util.function.Consumer<Boolean> changed) {
        MaterialCheckBox v = new MaterialCheckBox(activity);
        v.setText(label);
        v.setChecked(on);
        v.setOnCheckedChangeListener((b, value) -> changed.accept(value));
        box.addView(v);
    }
}
