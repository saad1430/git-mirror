package com.saad1430.gitmirror;

import android.graphics.Bitmap;
import android.graphics.Color;
import android.graphics.drawable.BitmapDrawable;
import android.view.LayoutInflater;
import android.view.View;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.TextView;

import com.google.android.material.button.MaterialButton;
import com.google.android.material.dialog.MaterialAlertDialogBuilder;
import com.google.android.material.materialswitch.MaterialSwitch;
import com.journeyapps.barcodescanner.ScanOptions;

import org.json.JSONArray;
import org.json.JSONObject;

import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/**
 * The Devices page. A shared device shows its code and who is connected. One that is not shared lists the shared
 * devices on the network, connects to one with its code, and then shows and controls that device.
 */
final class DevicesPage {
    /** How often the page asks again while it is on screen. */
    private static final long REFRESH_MS = 4000;

    final View root;
    private final MainActivity activity;
    /** Network requests can take seconds, so they don't share the thread that reads the app's state. */
    private final ExecutorService network = Executors.newSingleThreadExecutor();
    /** What was tapped, on a thread of its own so that it doesn't wait for a refresh. */
    private final ExecutorService taps = Executors.newSingleThreadExecutor();

    private final MaterialSwitch share;
    private final MaterialSwitch give;
    private final MaterialSwitch auto;
    private final MaterialSwitch[] what;
    private static final String[] WHAT = {"mirrors", "settings", "history", "account"};
    private final TextView error;
    private final MaterialButton sync;

    private JSONObject info;
    /** True while the switches are being set from code. */
    private boolean binding;
    private boolean reading;
    private long lastRead;
    /** Goes up with every tap: an answer that was asked for before it is out of date. */
    private int taken;
    private int working;
    /** Why the connected device could not be read the last time, or null. */
    private String unreachable;
    /** The code as it was last typed, so that a slip can be corrected instead of typing it all again. */
    private String typed = "";
    /** What the lists show now, so they are only rebuilt when something changed. */
    private String shownClients;
    private String shownFound;
    private String shownRemote;
    private String shownQr;

    private interface Job {
        void run() throws Native.Failure;
    }

    DevicesPage(MainActivity activity, View root) {
        this.activity = activity;
        this.root = root;
        share = root.findViewById(R.id.devices_share);
        give = root.findViewById(R.id.devices_give);
        auto = root.findViewById(R.id.devices_auto);
        error = root.findViewById(R.id.devices_error);
        sync = root.findViewById(R.id.devices_sync);
        what = new MaterialSwitch[] {root.findViewById(R.id.devices_what_mirrors), root.findViewById(R.id.devices_what_settings),
                root.findViewById(R.id.devices_what_history), root.findViewById(R.id.devices_what_account)};

        onToggle(share, on -> tap(() -> Native.request("lan_share", Native.args("on", on))));
        onToggle(give, on -> tap(() -> Native.request("lan_give_account", Native.args("on", on))));
        onToggle(auto, on -> tap(() -> Native.request("lan_auto", Native.args("on", on))));
        for (MaterialSwitch s : what) {
            onToggle(s, on -> saveWhat());
        }
        root.findViewById(R.id.devices_copy).setOnClickListener(v -> {
            if (info != null) {
                activity.copy("Git Mirror code", info.optString("code"));
                activity.message("Code copied.");
            }
        });
        root.findViewById(R.id.devices_new_code).setOnClickListener(v -> new MaterialAlertDialogBuilder(activity)
                .setTitle("Make a new code?")
                .setMessage("Devices that use the old code are disconnected until they enter the new one.")
                .setPositiveButton("New code", (d, w) -> tap(() -> Native.request("lan_new_code")))
                .setNegativeButton("Cancel", null)
                .show());
        root.findViewById(R.id.devices_scan).setOnClickListener(v -> activity.scanner.launch(new ScanOptions()
                .setDesiredBarcodeFormats(ScanOptions.QR_CODE)
                .setPrompt("Scan the code shown on the other device")
                .setBeepEnabled(false)
                .setOrientationLocked(false)));
        root.findViewById(R.id.devices_manual).setOnClickListener(v -> askCode(null, ""));
        root.findViewById(R.id.devices_update).setOnClickListener(v -> activity.openUpdates(true));
        sync.setOnClickListener(v -> tap(() -> Native.request("lan_sync")));
        root.findViewById(R.id.devices_disconnect).setOnClickListener(v -> tap(() -> Native.request("lan_unpair")));
        root.findViewById(R.id.devices_remote_check).setOnClickListener(v -> command(v.getTag() != null ? "stop" : "check"));
    }

    private void onToggle(MaterialSwitch view, java.util.function.Consumer<Boolean> changed) {
        view.setOnCheckedChangeListener((b, on) -> {
            if (!binding) {
                changed.accept(on);
            }
        });
    }

    private void saveWhat() {
        JSONObject next = new JSONObject();
        try {
            for (int i = 0; i < WHAT.length; i++) {
                next.put(WHAT[i], what[i].isChecked());
            }
        } catch (org.json.JSONException impossible) {
            return; // a boolean under a fixed key cannot fail
        }
        tap(() -> Native.request("lan_options", Native.args("what", next)));
    }

    void load() {
        read();
    }

    /** Called about once a second while the page is on screen. */
    void tick() {
        if (System.currentTimeMillis() - lastRead >= REFRESH_MS) {
            read();
        }
    }

    /** A QR code was scanned: connect right away. */
    void scanned(String text) {
        connect(text, "");
    }

    void close() {
        network.shutdown();
        taps.shutdown();
    }

    // ---------- requests ----------

    private void connect(String code, String address) {
        activity.message("Connecting…");
        tap(() -> Native.request("lan_pair", Native.args("code", code, "address", address)));
    }

    private void command(String method, Object... args) {
        tap(() -> Native.request("lan_remote", Native.args("method", method, "args", Native.args(args))));
    }

    /** Does what was tapped, says so when it fails, and shows the result. */
    private void tap(Job job) {
        if (taps.isShutdown()) {
            return;
        }
        taken++;
        working++;
        showError(null);
        taps.execute(() -> {
            String problem = null;
            try {
                job.run();
            } catch (Native.Failure f) {
                problem = f.getMessage();
            }
            String text = problem;
            activity.runOnUiThread(() -> {
                working--;
                showError(text);
                reading = false; // an answer from before the tap is dropped, so ask again now
                read();
            });
        });
    }

    /** What is known here comes first, so the page is never empty while the network is asked for the rest. */
    private void read() {
        if (reading || working > 0 || network.isShutdown()) {
            return;
        }
        reading = true;
        lastRead = System.currentTimeMillis();
        int asked = taken;
        network.execute(() -> {
            try {
                JSONObject i = Native.requestObject("lan_info");
                onScreen(asked, () -> showInfo(i));
                if (i.optBoolean("paired")) {
                    JSONObject state = null;
                    String problem = null;
                    try {
                        state = Native.requestObject("lan_remote", Native.args("method", "state", "args", new JSONObject()));
                    } catch (Native.Failure f) {
                        problem = f.getMessage();
                    }
                    JSONObject after = Native.requestObject("lan_info"); // the answer says which version it has
                    JSONObject s = state;
                    String p = problem;
                    onScreen(asked, () -> {
                        // When the versions differ the card already says what to update
                        boolean differs = MainActivity.optString(after.optJSONObject("peer"), "advice") != null;
                        unreachable = differs ? null : p;
                        showInfo(after);
                        showRemote(s);
                    });
                } else if (!i.optBoolean("sharing")) {
                    Object found = Native.request("lan_search");
                    onScreen(asked, () -> showFound(found instanceof JSONArray ? (JSONArray) found : new JSONArray()));
                }
            } catch (Native.Failure f) {
                onScreen(asked, () -> showError(f.getMessage()));
            }
            onScreen(asked, () -> reading = false);
        });
    }

    private void onScreen(int asked, Runnable show) {
        activity.runOnUiThread(() -> {
            if (asked == taken && !network.isShutdown()) {
                show.run();
            }
        });
    }

    // ---------- showing it ----------

    private void showError(String text) {
        error.setText(text);
        show(error, text != null && !text.isEmpty());
    }

    private static void show(View view, boolean on) {
        view.setVisibility(on ? View.VISIBLE : View.GONE);
    }

    private void showInfo(JSONObject i) {
        info = i;
        boolean sharing = i.optBoolean("sharing");
        boolean paired = i.optBoolean("paired");
        binding = true;
        share.setChecked(sharing);
        give.setChecked(i.optBoolean("give_account"));
        auto.setChecked(i.optBoolean("auto"));
        JSONObject w = i.optJSONObject("what");
        for (int n = 0; w != null && n < WHAT.length; n++) {
            what[n].setChecked(w.optBoolean(WHAT[n]));
        }
        binding = false;

        ((TextView) root.findViewById(R.id.devices_share_hint)).setText(sharing
                ? "Other devices on this network can connect to this one with its code, sync with it and control it."
                : "Off: this device connects to another one that is shared. Turn it on to let others connect to this one.");
        show(root.findViewById(R.id.devices_code_card), sharing);
        show(root.findViewById(R.id.devices_clients_card), sharing);
        show(root.findViewById(R.id.devices_search_card), !sharing && !paired);
        show(root.findViewById(R.id.devices_peer_card), paired);
        show(root.findViewById(R.id.devices_what_card), paired);
        if (!paired) {
            unreachable = null;
            show(root.findViewById(R.id.devices_remote_card), false);
        }
        if (sharing) {
            showSharing(i);
        } else if (paired) {
            showPeer(i);
        }
    }

    private void showSharing(JSONObject i) {
        ((TextView) root.findViewById(R.id.devices_steps)).setText("1. Open Devices in Git Mirror on the other device.\n2. Choose “"
                + i.optString("name") + "” in its list.\n3. Enter this code there, or scan the picture:");
        ((TextView) root.findViewById(R.id.devices_code)).setText(i.optString("code"));
        String address = MainActivity.optString(i, "address");
        String problem = MainActivity.optString(i, "error");
        ((TextView) root.findViewById(R.id.devices_address)).setText(problem != null ? problem
                : address != null ? "Address: " + address : "Connect to a Wi-Fi network first, so others can find this device.");
        showQr(i.optJSONArray("qr"));

        JSONArray clients = i.optJSONArray("clients");
        String now = String.valueOf(clients);
        if (now.equals(shownClients)) {
            return;
        }
        shownClients = now;
        LinearLayout list = root.findViewById(R.id.devices_clients);
        list.removeAllViews();
        for (int n = 0; clients != null && n < clients.length(); n++) {
            JSONObject c = clients.optJSONObject(n);
            String advice = MainActivity.optString(c, "advice");
            View row = deviceRow(list, c.optString("name"), describe(c) + (advice != null ? "\n" + advice : ""));
            MaterialButton update = row.findViewById(R.id.device_connect);
            update.setText("Update");
            show(update, "update_this".equals(c.optString("versions")));
            update.setOnClickListener(v -> activity.openUpdates(true));
        }
        if (list.getChildCount() == 0) {
            TextView none = new TextView(activity);
            none.setText("None yet.");
            list.addView(none);
        }
    }

    private void showQr(JSONArray rows) {
        String now = String.valueOf(rows);
        if (rows == null || rows.length() == 0 || now.equals(shownQr)) {
            return;
        }
        shownQr = now;
        // One pixel per square plus the white margin scanners need; the view enlarges it without smoothing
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
        BitmapDrawable image = new BitmapDrawable(activity.getResources(), dots);
        image.setFilterBitmap(false);
        image.setAntiAlias(false);
        ((ImageView) root.findViewById(R.id.devices_qr)).setImageDrawable(image);
    }

    private static String versionText(JSONObject device) {
        String version = MainActivity.optString(device, "version");
        return version == null ? "Older version" : "Version " + version;
    }

    private static String describe(JSONObject device) {
        return (device.optBoolean("online") ? "Online" : "Offline") + " · " + versionText(device);
    }

    private View deviceRow(LinearLayout list, String name, String detail) {
        View row = LayoutInflater.from(activity).inflate(R.layout.item_device, list, false);
        ((TextView) row.findViewById(R.id.device_name)).setText(name);
        ((TextView) row.findViewById(R.id.device_detail)).setText(detail);
        list.addView(row);
        return row;
    }

    private void showFound(JSONArray found) {
        show(root.findViewById(R.id.devices_looking), found.length() == 0);
        String now = found.toString();
        if (now.equals(shownFound)) {
            return;
        }
        shownFound = now;
        LinearLayout list = root.findViewById(R.id.devices_found);
        list.removeAllViews();
        for (int n = 0; n < found.length(); n++) {
            JSONObject f = found.optJSONObject(n);
            String name = f.optString("name");
            String detail = versionText(f);
            if ("update_this".equals(f.optString("versions"))) {
                detail += ". This device is behind: update it to sync.";
            } else if ("update_other".equals(f.optString("versions"))) {
                detail += ". It is behind this device: update it to sync.";
            }
            deviceRow(list, name, detail).findViewById(R.id.device_connect)
                    .setOnClickListener(v -> askCode(name, f.optString("address")));
        }
    }

    /** Asks for the code of a device from the list, or for address and code when `name` is null. */
    private void askCode(String name, String address) {
        View view = LayoutInflater.from(activity).inflate(R.layout.dialog_pair, null);
        TextView code = view.findViewById(R.id.pair_code);
        TextView where = view.findViewById(R.id.pair_address);
        where.setText(address);
        code.setText(typed);
        show(view.findViewById(R.id.pair_address_layout), name == null);
        ((TextView) view.findViewById(R.id.pair_hint)).setText(name != null
                ? "Enter the code shown on " + name + ", under Devices."
                : "Both devices have to be on the same network, and “Share this device” on at the other one. If it still is not "
                        + "listed, enter the address and code it shows. A computer’s firewall also has to let Git Mirror through.");
        new MaterialAlertDialogBuilder(activity)
                .setTitle(name != null ? "Connect to " + name : "Connect with an address")
                .setView(view)
                .setPositiveButton("Connect", (d, w) -> {
                    typed = MainActivity.text(code);
                    connect(typed, MainActivity.text(where));
                })
                .setNegativeButton("Cancel", null)
                .show();
        code.requestFocus();
    }

    private void showPeer(JSONObject i) {
        JSONObject peer = i.optJSONObject("peer");
        String versions = peer == null ? "same" : peer.optString("versions");
        String last = i.optString("last");
        ((TextView) root.findViewById(R.id.devices_peer_name)).setText("Connected to " + i.optString("paired_name"));
        String status = unreachable != null ? unreachable : peer == null ? "Looking for it…" : describe(peer);
        boolean same = "same".equals(versions);
        ((TextView) root.findViewById(R.id.devices_peer_status)).setText(status + (same && unreachable == null && !last.isEmpty() ? "\n" + last : ""));
        TextView advice = root.findViewById(R.id.devices_peer_advice);
        String text = MainActivity.optString(peer, "advice");
        advice.setText(text);
        show(advice, text != null);
        show(root.findViewById(R.id.devices_update), "update_this".equals(versions));
        sync.setEnabled(same && working == 0);
    }

    /** The connected device's mirrors; null when they can't be read. */
    private void showRemote(JSONObject state) {
        show(root.findViewById(R.id.devices_remote_card), state != null);
        if (state == null) {
            return;
        }
        boolean busy = state.optBoolean("busy");
        ((TextView) root.findViewById(R.id.devices_remote_title)).setText("Mirrors on " + info.optString("paired_name"));
        MaterialButton check = root.findViewById(R.id.devices_remote_check);
        check.setText(busy ? "Stop its check" : "Check all");
        check.setTag(busy ? "busy" : null);
        String now = String.valueOf(state.optJSONArray("mirrors"));
        if (now.equals(shownRemote)) {
            return;
        }
        shownRemote = now;
        LinearLayout list = root.findViewById(R.id.devices_remote);
        list.removeAllViews();
        JSONArray mirrors = state.optJSONArray("mirrors");
        for (int n = 0; mirrors != null && n < mirrors.length(); n++) {
            JSONObject m = mirrors.optJSONObject(n);
            String dst = m.optString("dst");
            View row = LayoutInflater.from(activity).inflate(R.layout.item_remote_mirror, list, false);
            ((TextView) row.findViewById(R.id.remote_dst)).setText(dst);
            ((TextView) row.findViewById(R.id.remote_status)).setText(m.optString("status"));
            MaterialSwitch on = row.findViewById(R.id.remote_enabled);
            on.setChecked(m.optBoolean("enabled"));
            on.setOnCheckedChangeListener((b, value) -> {
                shownRemote = null; // if it is refused, the next answer puts the switch back
                command("set_enabled", "dst", dst, "on", value);
            });
            row.findViewById(R.id.remote_check).setOnClickListener(v -> command("check", "dst", dst));
            list.addView(row);
        }
    }
}
