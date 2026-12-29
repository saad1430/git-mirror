package com.saad1430.gitmirror;

import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.content.Intent;
import android.graphics.Bitmap;
import android.graphics.Color;
import android.text.InputType;
import android.view.View;
import android.widget.Button;
import android.widget.EditText;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.TextView;

import com.google.android.material.checkbox.MaterialCheckBox;
import com.journeyapps.barcodescanner.ScanOptions;

import org.json.JSONArray;
import org.json.JSONObject;

import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/** The Devices page: share this phone, or connect to another device and control it. */
final class DevicesPage {
    final View root;
    private final MainActivity activity;
    private final LinearLayout box;
    /** Network requests can take seconds, so they don't share the thread that reads the app's state. */
    private final ExecutorService network = Executors.newSingleThreadExecutor();
    private JSONObject info;
    private JSONObject remote;
    private String message = "";
    /** What has been typed, kept while the page is drawn again. */
    private String typed = "";
    private EditText link;

    private interface Job {
        void run() throws Native.Failure;
    }

    DevicesPage(MainActivity activity, View root) {
        this.activity = activity;
        this.root = root;
        box = root.findViewById(R.id.devices_box);
    }

    void load() {
        run(() -> { });
    }

    /** A QR code was scanned: connect right away. */
    void scanned(String text) {
        typed = text;
        link = null;
        connect(text);
    }

    void close() {
        network.shutdown();
    }

    private void connect(String text) {
        message = "Connecting…";
        if (info != null) {
            draw();
        }
        run(() -> Native.request("lan_pair", Native.args("code", text, "address", "")));
    }

    /** Runs a job off the screen's thread, then reads what there is to show and draws it again. */
    private void run(Job job) {
        if (network.isShutdown()) {
            return;
        }
        network.execute(() -> {
            String problem = null;
            JSONObject i = null;
            JSONObject s = null;
            try {
                job.run();
            } catch (Native.Failure f) {
                problem = f.getMessage();
            }
            try {
                i = Native.requestObject("lan_info");
                if (i.optBoolean("paired")) {
                    s = Native.requestObject("lan_remote", Native.args("method", "state", "args", new JSONObject()));
                }
            } catch (Native.Failure f) {
                problem = problem == null ? f.getMessage() : problem;
            }
            String text = problem;
            JSONObject newInfo = i;
            JSONObject state = s;
            activity.runOnUiThread(() -> {
                message = text == null ? "" : text;
                remote = state;
                if (newInfo != null && !network.isShutdown()) {
                    info = newInfo;
                    draw();
                }
            });
        });
    }

    private void command(String method, Object... args) {
        run(() -> Native.request("lan_remote", Native.args("method", method, "args", Native.args(args))));
    }

    private void draw() {
        if (link != null) {
            typed = link.getText().toString();
            link = null;
        }
        box.removeAllViews();
        if (!message.isEmpty()) {
            text(message);
        }
        boolean sharing = info.optBoolean("sharing");
        check("Share this device", sharing, on -> run(() -> Native.request("lan_share", Native.args("on", on))));
        if (sharing) {
            drawShare();
        }
        if (!info.optBoolean("paired")) {
            text("\nConnect to another device");
            button("Scan QR code", () -> activity.scanner.launch(new ScanOptions()
                    .setDesiredBarcodeFormats(ScanOptions.QR_CODE)
                    .setPrompt("Scan the code shown on the other device")
                    .setBeepEnabled(false)
                    .setOrientationLocked(false)));
            link = new EditText(activity);
            link.setHint("…or paste the link or code");
            link.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
            link.setText(typed);
            box.addView(link);
            button("Connect", () -> connect(link.getText().toString()));
        } else {
            drawConnected();
        }
    }

    private void drawShare() {
        String shared = info.optString("link");
        JSONArray rows = info.optJSONArray("qr");
        if (rows != null && rows.length() > 0) {
            // One pixel per square plus the white margin scanners need, then enlarged without smoothing
            int side = rows.length() + 8;
            Bitmap dots = Bitmap.createBitmap(side, side, Bitmap.Config.RGB_565);
            dots.eraseColor(Color.WHITE);
            for (int y = 0; y < rows.length(); y++) {
                String row = rows.optString(y);
                for (int x = 0; x < row.length(); x++) {
                    if (row.charAt(x) == '1') {
                        dots.setPixel(x + 4, y + 4, Color.BLACK);
                    }
                }
            }
            int size = Math.round(220 * activity.getResources().getDisplayMetrics().density);
            ImageView image = new ImageView(activity);
            image.setImageBitmap(Bitmap.createScaledBitmap(dots, size, size, false));
            image.setContentDescription("Pairing QR code");
            box.addView(image, new LinearLayout.LayoutParams(size, size));
        }
        text("Code: " + info.optString("code")).setTextIsSelectable(true);
        button("Copy link", () -> {
            ClipboardManager clipboard = (ClipboardManager) activity.getSystemService(Context.CLIPBOARD_SERVICE);
            clipboard.setPrimaryClip(ClipData.newPlainText("Git Mirror pairing link", shared));
        });
        button("Send link", () -> activity.startActivity(Intent.createChooser(
                new Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_TEXT, shared), "Send link")));
        button("New code", () -> run(() -> Native.request("lan_new_code")));
        check("Allow the GitHub sign-in to be copied", info.optBoolean("give_account"),
                on -> run(() -> Native.request("lan_give_account", Native.args("on", on))));
        if (!info.isNull("error")) {
            text(info.optString("error"));
        }
    }

    private void drawConnected() {
        text("\nConnected. " + info.optString("last"));
        check("Sync automatically", info.optBoolean("auto"), on -> run(() -> Native.request("lan_auto", Native.args("on", on))));
        JSONObject what = info.optJSONObject("what");
        if (what != null) {
            choice(what, "mirrors", "Sync mirrors");
            choice(what, "settings", "Sync settings");
            choice(what, "history", "Sync stats and history");
            choice(what, "account", "Sync GitHub sign-in");
        }
        button("Sync now", () -> run(() -> Native.request("lan_sync")));
        button("Refresh", this::load);
        button("Disconnect", () -> run(() -> Native.request("lan_unpair")));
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

    private void choice(JSONObject what, String key, String label) {
        check(label, what.optBoolean(key), on -> {
            try {
                JSONObject next = new JSONObject(what.toString()).put(key, on.booleanValue());
                what.put(key, on.booleanValue());
                run(() -> Native.request("lan_options", Native.args("what", next)));
            } catch (org.json.JSONException ignored) {
                // a boolean under a fixed key cannot fail
            }
        });
    }

    private TextView text(String value) {
        TextView v = new TextView(activity);
        v.setText(value);
        box.addView(v);
        return v;
    }

    private void button(String label, Runnable action) {
        Button v = new Button(activity);
        v.setText(label);
        v.setOnClickListener(x -> action.run());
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
