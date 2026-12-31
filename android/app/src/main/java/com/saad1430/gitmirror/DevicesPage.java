package com.saad1430.gitmirror;

import android.graphics.Bitmap;
import android.graphics.Color;
import android.graphics.drawable.BitmapDrawable;
import android.view.LayoutInflater;
import android.view.View;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.TextView;

import androidx.swiperefreshlayout.widget.SwipeRefreshLayout;

import com.google.android.material.button.MaterialButton;
import com.google.android.material.dialog.MaterialAlertDialogBuilder;
import com.google.android.material.materialswitch.MaterialSwitch;
import com.journeyapps.barcodescanner.ScanOptions;

import org.json.JSONArray;
import org.json.JSONObject;

import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/**
 * The Devices page. A shared device shows how to connect to it and who is paired. One that is not shared lists the shared
 * devices on the network and connects to one with the 6-digit code it shows. What a connected device does shows on the Mirrors and
 * Activity pages; its mirrors are listed here only when the two lists are not kept the same.
 */
final class DevicesPage {
    /** How often the page asks again while it is on screen. */
    private static final long REFRESH_MS = 2000;

    final View root;
    private final MainActivity activity;
    /** Network requests can take seconds, so they don't share the thread that reads the app's state. */
    private final ExecutorService network = Executors.newSingleThreadExecutor();
    /** What was tapped, on a thread of its own so that it doesn't wait for a refresh. */
    private final ExecutorService taps = Executors.newSingleThreadExecutor();
    /** Disconnecting never waits for a request to a device that may not answer. */
    private final ExecutorService urgent = Executors.newSingleThreadExecutor();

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
    /** Goes up when the user disconnects: what earlier taps then still report no longer matters. */
    private int disconnects;
    /** The user started a scan, which the engine may not have confirmed yet. */
    private boolean scanAsked;
    /** The code as it was last typed, so that a slip can be corrected instead of typing it all again. */
    private String typed = "";
    /** Asks for the code while the other device shows it. */
    private androidx.appcompat.app.AlertDialog codeBox;
    /** Why the last tap failed, or null. */
    private String problem;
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
        root.findViewById(R.id.devices_scan).setOnClickListener(v -> activity.scanner.launch(new ScanOptions()
                .setDesiredBarcodeFormats(ScanOptions.QR_CODE)
                .setPrompt("Scan the picture shown on the other device, under Devices")
                .setBeepEnabled(false)
                .setOrientationLocked(false)));
        root.findViewById(R.id.devices_search).setOnClickListener(v -> scan(!isScanning()));
        root.findViewById(R.id.devices_peer_search).setOnClickListener(v -> scan(!isScanning()));
        // Pull the page down at the top to scan again
        SwipeRefreshLayout pull = (SwipeRefreshLayout) root;
        pull.setOnRefreshListener(() -> {
            scan(true);
            // The bar in the card shows the scan itself, so the spinner only has to confirm the pull
            pull.postDelayed(() -> pull.setRefreshing(false), 700);
        });
        root.findViewById(R.id.devices_manual).setOnClickListener(v -> askAddress());
        root.findViewById(R.id.devices_update).setOnClickListener(v -> activity.openUpdates(true));
        sync.setOnClickListener(v -> tap(() -> Native.request("lan_sync")));
        root.findViewById(R.id.devices_disconnect).setOnClickListener(v -> disconnect());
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

    /** The page was opened. It only shows what is known: a scan starts with the button or by pulling the page down. */
    void load() {
        read();
    }

    private void scan(boolean on) {
        scanAsked = on;
        tap(() -> Native.request("lan_scan_on", Native.args("on", on)));
    }

    /** The page was left, or the app was: a scan must not go on by itself when the user comes back. */
    void left() {
        if (scanAsked || isScanning()) {
            scan(false);
        }
    }

    private boolean isScanning() {
        return info != null && info.optBoolean("scanning");
    }

    /** Called about once a second while the page is on screen. */
    void tick() {
        if (System.currentTimeMillis() - lastRead >= REFRESH_MS) {
            read();
        }
    }

    /** A QR code was scanned: connect right away. */
    void scanned(String text) {
        activity.message("Connecting…");
        tap(() -> Native.request("lan_scan", Native.args("link", text)));
    }

    void close() {
        network.shutdown();
        taps.shutdown();
        urgent.shutdown();
        if (codeBox != null) {
            codeBox.dismiss();
        }
    }

    // ---------- requests ----------

    /** Asks a shared device to show its code; the box to type it opens when it does. */
    private void ask(String address) {
        typed = "";
        activity.message("Asking for a code…");
        tap(() -> Native.request("lan_ask", Native.args("address", address)));
    }

    private void command(String method, Object... args) {
        tap(() -> Native.request("lan_remote", Native.args("method", method, "args", Native.args(args))));
    }

    private void disconnect() {
        disconnects++;
        tap(urgent, () -> Native.request("lan_unpair"));
        // Gone right away; the next answer shows the search
        for (int id : new int[] {R.id.devices_peer_card, R.id.devices_what_card, R.id.devices_remote_card}) {
            show(root.findViewById(id), false);
        }
        show(root.findViewById(R.id.devices_search_card), true);
    }

    private void tap(Job job) {
        tap(taps, job);
    }

    /** Does what was tapped, says so when it fails, and shows the result. */
    private void tap(ExecutorService where, Job job) {
        if (where.isShutdown()) {
            return;
        }
        int before = disconnects;
        taken++;
        working++;
        showError(null);
        where.execute(() -> {
            String failed = null;
            try {
                job.run();
            } catch (Native.Failure f) {
                failed = f.getMessage();
            }
            String text = failed;
            activity.runOnUiThread(() -> {
                working--;
                if (before == disconnects) {
                    showError(text);
                }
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
                    JSONObject same = i.optJSONObject("what");
                    if (isOnline(i) && same != null && !same.optBoolean("mirrors")) {
                        try {
                            state = Native.requestObject("lan_remote", Native.args("method", "state", "args", new JSONObject()));
                        } catch (Native.Failure f) {
                            state = null; // the card above says that it can't be reached
                        }
                    }
                    JSONObject s = state;
                    onScreen(asked, () -> showRemote(s));
                } else if (!i.optBoolean("sharing") && i.optBoolean("scanning")) {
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
        problem = text;
        error.setText(text);
        show(error, text != null && !text.isEmpty());
    }

    private static boolean isOnline(JSONObject i) {
        JSONObject peer = i.optJSONObject("peer");
        return peer != null && peer.optBoolean("online");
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
                ? "Other devices on this network can connect to this one."
                : paired ? "Turning this on disconnects from " + i.optString("paired_name") + ", and lets other devices connect to this one instead."
                : "Off: this device connects to another one that is shared. Turn it on to let others connect to this one.");
        show(root.findViewById(R.id.devices_code_card), sharing);
        show(root.findViewById(R.id.devices_clients_card), sharing);
        show(root.findViewById(R.id.devices_search_card), !sharing && !paired);
        show(root.findViewById(R.id.devices_peer_card), paired);
        show(root.findViewById(R.id.devices_what_card), paired);
        if (!paired) {
            show(root.findViewById(R.id.devices_remote_card), false);
        }
        boolean scanning = i.optBoolean("scanning");
        show(root.findViewById(R.id.devices_searching), scanning);
        ((TextView) root.findViewById(R.id.devices_looking)).setText(scanning
                ? "Looking… Turn on “Share this device” on the other one, and it shows up here."
                : "Not scanning. Turn on “Share this device” on the other one, then press Scan devices or pull the page down.");
        for (int id : new int[] {R.id.devices_search, R.id.devices_peer_search}) {
            ((MaterialButton) root.findViewById(id)).setText(scanning ? "Stop scanning" : "Scan devices");
        }
        show(root.findViewById(R.id.devices_peer_search), !isOnline(i));
        String entering = MainActivity.optString(i, "entering");
        if (entering == null) {
            if (codeBox != null) {
                codeBox.dismiss();
                codeBox = null;
            }
        } else if (codeBox == null && working == 0) {
            askCode(entering);
        }
        if (sharing) {
            showSharing(i);
        } else if (paired) {
            showPeer(i);
        }
    }

    private void showSharing(JSONObject i) {
        ((TextView) root.findViewById(R.id.devices_steps)).setText("1. Open Devices in Git Mirror on the other device.\n2. Press Connect next to “"
                + i.optString("name") + "”.\n3. A 6-digit code appears here. Type it there.\n\nOr scan this picture with a phone:");
        String address = MainActivity.optString(i, "address");
        String unable = MainActivity.optString(i, "error");
        ((TextView) root.findViewById(R.id.devices_address)).setText(unable != null ? unable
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
            MaterialButton button = row.findViewById(R.id.device_connect);
            if ("update_this".equals(c.optString("versions"))) {
                button.setText("Update");
                button.setOnClickListener(v -> activity.openUpdates(true));
            } else {
                button.setText("Remove");
                button.setOnClickListener(v -> new MaterialAlertDialogBuilder(activity)
                        .setTitle("Remove " + c.optString("name") + "?")
                        .setMessage("It is disconnected and needs a new code to connect again.")
                        .setPositiveButton("Remove", (d, w) -> tap(() -> Native.request("lan_remove", Native.args("id", c.optString("id")))))
                        .setNegativeButton("Cancel", null)
                        .show());
            }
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
            View connect = deviceRow(list, name, detail).findViewById(R.id.device_connect);
            connect.setEnabled("same".equals(f.optString("versions")));
            connect.setOnClickListener(v -> ask(f.optString("address")));
        }
    }

    private void askAddress() {
        View view = LayoutInflater.from(activity).inflate(R.layout.dialog_pair, null);
        TextView where = view.findViewById(R.id.pair_address);
        show(view.findViewById(R.id.pair_address_layout), true);
        show(view.findViewById(R.id.pair_code_layout), false);
        ((TextView) view.findViewById(R.id.pair_hint)).setText("Both devices have to be on the same network, and “Share this device” on at the "
                + "other one. If it still is not listed, enter the address it shows. A computer’s firewall also has to let Git Mirror through.");
        new MaterialAlertDialogBuilder(activity)
                .setTitle("Connect with an address")
                .setView(view)
                .setPositiveButton("Connect", (d, w) -> ask(MainActivity.text(where)))
                .setNegativeButton("Cancel", null)
                .show();
        where.requestFocus();
    }

    /** `name` shows a code now: asks for it. After a wrong one this opens again and says so. */
    private void askCode(String name) {
        View view = LayoutInflater.from(activity).inflate(R.layout.dialog_pair, null);
        TextView code = view.findViewById(R.id.pair_code);
        code.setText(typed);
        ((TextView) view.findViewById(R.id.pair_hint)).setText((problem != null ? problem + "\n\n" : "") + "Type the 6-digit code that " + name + " shows now.");
        codeBox = new MaterialAlertDialogBuilder(activity)
                .setTitle("Connect to " + name)
                .setView(view)
                .setCancelable(false)
                .setPositiveButton("Connect", (d, w) -> {
                    codeBox = null;
                    typed = MainActivity.text(code);
                    tap(() -> Native.request("lan_enter", Native.args("code", typed)));
                })
                .setNegativeButton("Cancel", (d, w) -> {
                    codeBox = null;
                    tap(() -> Native.request("lan_cancel"));
                })
                .show();
        code.requestFocus();
        if (codeBox.getWindow() != null) {
            codeBox.getWindow().setSoftInputMode(android.view.WindowManager.LayoutParams.SOFT_INPUT_STATE_VISIBLE);
        }
    }

    private void showPeer(JSONObject i) {
        JSONObject peer = i.optJSONObject("peer");
        String name = i.optString("paired_name");
        String problem = MainActivity.optString(i, "problem");
        String advice = MainActivity.optString(peer, "advice");
        boolean online = isOnline(i);
        String versions = peer == null ? "same" : peer.optString("versions");
        boolean same = "same".equals(versions);
        ((TextView) root.findViewById(R.id.devices_peer_name)).setText(online ? "Connected to " + name
                : problem != null ? name + " can’t be reached"
                : i.optBoolean("scanning") ? "Looking for " + name + "…" : "Not connected to " + name);
        String status;
        if (online) {
            status = describe(peer) + (same ? "\nMirrors and Activity show both devices live. Checks you start ask which one should do it." : "");
        } else {
            status = "That device has to be on, shared and on this network. A scan finds it again." + (problem != null ? "\n" + problem : "");
        }
        ((TextView) root.findViewById(R.id.devices_peer_status)).setText(status);
        TextView text = root.findViewById(R.id.devices_peer_advice);
        text.setText(advice);
        show(text, online && advice != null);
        show(root.findViewById(R.id.devices_update), "update_this".equals(versions));
        ((MaterialButton) root.findViewById(R.id.devices_disconnect)).setText(online ? "Disconnect" : "Forget this device");
        sync.setEnabled(online && same && working == 0);
        String last = i.optString("last");
        TextView result = root.findViewById(R.id.devices_last);
        result.setText(last);
        show(result, online && same && !last.isEmpty());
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
