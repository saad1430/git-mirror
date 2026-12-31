package com.saad1430.gitmirror;

import android.Manifest;
import android.content.ActivityNotFoundException;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.content.res.Configuration;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.text.Editable;
import android.text.TextWatcher;
import android.view.LayoutInflater;
import android.view.Menu;
import android.view.MenuItem;
import android.view.View;
import android.view.ViewGroup;
import android.widget.Button;
import android.widget.TextView;

import androidx.activity.OnBackPressedCallback;
import androidx.appcompat.app.AlertDialog;
import androidx.appcompat.app.AppCompatActivity;
import androidx.core.app.ActivityCompat;
import androidx.core.content.ContextCompat;

import com.google.android.material.appbar.MaterialToolbar;
import com.google.android.material.bottomnavigation.BottomNavigationView;
import com.google.android.material.checkbox.MaterialCheckBox;
import com.google.android.material.navigation.NavigationBarView;
import com.google.android.material.navigationrail.NavigationRailView;
import com.google.android.material.dialog.MaterialAlertDialogBuilder;
import com.google.android.material.floatingactionbutton.ExtendedFloatingActionButton;
import com.google.android.material.progressindicator.CircularProgressIndicator;
import com.google.android.material.progressindicator.LinearProgressIndicator;
import com.google.android.material.snackbar.Snackbar;
import com.google.android.material.textfield.TextInputEditText;
import com.google.android.material.textfield.TextInputLayout;

import org.json.JSONObject;

import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.function.Consumer;

/** The only screen: four pages (mirrors, activity, statistics, settings) over the Rust engine. */
public class MainActivity extends AppCompatActivity {
    static final String TOKEN_PAGE =
            "https://github.com/settings/tokens/new?scopes=repo,workflow&description=git-mirror&default_expires_at=30";
    private static final long POLL_MS = 1000;
    static final String EXTRA_UPDATES = "com.saad1430.gitmirror.UPDATES";

    /** Survives the screen being recreated (theme change, rotation), so a notice is shown once. */
    private static long lastNoticeId = -1;
    /** The last answer from the engine, so a rebuilt screen starts with it instead of with empty cards. */
    private static JSONObject lastState;

    final Handler main = new Handler(Looper.getMainLooper());
    private final ExecutorService io = Executors.newSingleThreadExecutor();

    private MaterialToolbar toolbar;
    private LinearProgressIndicator topProgress;
    private View topStatus;
    private TextView topAction;
    private View content;
    private ExtendedFloatingActionButton fab;
    private BottomNavigationView nav;
    private NavigationRailView rail;
    private boolean navSyncing;

    private MirrorsPage mirrorsPage;
    private ActivityPage activityPage;
    private StatsPage statsPage;
    private SettingsPage settingsPage;
    private DevicesPage devicesPage;
    final androidx.activity.result.ActivityResultLauncher<com.journeyapps.barcodescanner.ScanOptions> scanner =
            registerForActivityResult(new com.journeyapps.barcodescanner.ScanContract(), result -> {
                if (result.getContents() != null) {
                    devicesPage.scanned(result.getContents());
                }
            });
    StorageSetup storageSetup;
    private int page = R.id.nav_mirrors;

    /** The last state from the engine; null until the first answer. */
    JSONObject state;
    private boolean polling;
    private boolean pollInFlight;
    private boolean destroyed;

    private AlertDialog signInDialog;
    private AlertDialog askingBox;
    private String askingCode;
    /** Refused a moment ago: an answer from before that must not show it again. */
    private String refusedCode;
    private boolean signInSeenActive;
    /** The "closing in N s" message of "Quit after the next check", while its countdown runs. */
    private Snackbar quitBar;

    private final Runnable poll = new Runnable() {
        @Override
        public void run() {
            if (!polling) {
                return;
            }
            refresh();
            main.postDelayed(this, POLL_MS);
        }
    };

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        GitMirrorApp.applyAmoled(this);
        super.onCreate(savedInstanceState);
        // super.onCreate lets the dynamic-colour support lay its own colours over the theme, which can paint over
        // the black. The overlay goes on again, after that and before any view is made.
        GitMirrorApp.applyAmoled(this);
        setContentView(R.layout.activity_main);

        toolbar = findViewById(R.id.toolbar);
        topProgress = findViewById(R.id.top_progress);
        topStatus = findViewById(R.id.top_status);
        topAction = findViewById(R.id.top_action);
        content = findViewById(R.id.content);
        fab = findViewById(R.id.fab_add);
        nav = findViewById(R.id.bottom_nav);
        rail = findViewById(R.id.nav_rail);

        storageSetup = new StorageSetup(this);
        if (!StorageLocation.setupDone(this)) {
            // First launch: nothing runs until the user has said where to keep the files (or skipped)
            // The screen is rebuilt afterwards, because its pages register result handlers that only work during onCreate
            storageSetup.showFirstRun(this::recreate);
            return;
        }
        begin(savedInstanceState);
    }

    /** Everything after the storage question: shows the pages and starts the background service. */
    private void begin(Bundle savedInstanceState) {
        if (GitMirrorApp.startError != null) {
            new MaterialAlertDialogBuilder(this)
                    .setTitle("Git Mirror could not start")
                    .setMessage(GitMirrorApp.startError)
                    .setCancelable(false)
                    .setPositiveButton("Close", (d, w) -> GitMirrorApp.quit(this, this))
                    .show();
            return;
        }

        // An installed update leaves its file behind in the cache; remove it
        Context appContext = getApplicationContext();
        new Thread(() -> ApkUpdater.cleanup(appContext), "git-mirror-update-cleanup").start();

        mirrorsPage = new MirrorsPage(this, findViewById(R.id.page_mirrors));
        activityPage = new ActivityPage(this, findViewById(R.id.page_activity));
        statsPage = new StatsPage(this, findViewById(R.id.page_stats));
        settingsPage = new SettingsPage(this, findViewById(R.id.page_settings));
        devicesPage = new DevicesPage(this, findViewById(R.id.page_devices));

        toolbar.inflateMenu(R.menu.main);
        toolbar.setOnMenuItemClickListener(this::onMenuItem);
        toolbar.setNavigationOnClickListener(v -> mirrorsPage.stopSelecting()); // the X shown while picking mirrors
        fab.setOnClickListener(v -> showAddMirror());

        if (savedInstanceState != null) {
            page = savedInstanceState.getInt("page", R.id.nav_mirrors);
        }
        NavigationBarView.OnItemSelectedListener navListener = item -> {
            if (!navSyncing) {
                showPage(item.getItemId());
            }
            return true;
        };
        nav.setOnItemSelectedListener(navListener);
        rail.setOnItemSelectedListener(navListener);
        limitWidth(statsPage.root, 640);
        limitWidth(settingsPage.root, 640);
        limitWidth(findViewById(R.id.devices_scroll), 640);
        applyDevicesTab();
        applyLayoutMode();
        showPage(page);
        if (lastState != null) {
            // A rebuilt screen (theme switch, ...) shows what it knew a moment ago until the first fresh answer
            // arrives, instead of flashing "sign in" and an empty list
            state = lastState;
            mirrorsPage.update(lastState);
            settingsPage.updateAccount(lastState);
        }
        openFrom(getIntent());

        getOnBackPressedDispatcher().addCallback(this, new OnBackPressedCallback(true) {
            @Override
            public void handleOnBackPressed() {
                if (mirrorsPage.isSelecting()) {
                    mirrorsPage.stopSelecting();
                } else if (page != R.id.nav_mirrors) {
                    showPage(R.id.nav_mirrors);
                } else {
                    // Leave the app but keep mirroring; "Shutdown" is the way to stop everything
                    moveTaskToBack(true);
                }
            }
        });

        // Android 13+ asks before an app may show its notification, including the "running" one
        if (Build.VERSION.SDK_INT >= 33
                && ContextCompat.checkSelfPermission(this, Manifest.permission.POST_NOTIFICATIONS)
                        != PackageManager.PERMISSION_GRANTED) {
            ActivityCompat.requestPermissions(this, new String[] {Manifest.permission.POST_NOTIFICATIONS}, 1);
        }
        String notice = StorageLocation.takeNotice(this);
        if (notice != null) {
            new MaterialAlertDialogBuilder(this)
                    .setTitle("Storage folder not available")
                    .setMessage(notice)
                    .setPositiveButton("OK", null)
                    .show();
        }
        if (!GitMirrorApp.isQuitting()) {
            MirrorService.start(this);
        }
        android.content.SharedPreferences ui = getSharedPreferences("ui", MODE_PRIVATE);
        if (!ignoresBatteryOptimisation() && !ui.getBoolean("asked_battery", false)) {
            ui.edit().putBoolean("asked_battery", true).apply();
            new MaterialAlertDialogBuilder(this)
                    .setTitle("Keep checking in the background?")
                    .setMessage("Android ends apps like this after a while to save battery. Allow Git Mirror to run in the "
                            + "background so scheduled checks keep happening. It only keeps the phone awake while a check runs.")
                    .setPositiveButton("Allow", (d, w) -> askToIgnoreBatteryOptimisation())
                    .setNegativeButton("Not now", null)
                    .show();
        }
    }

    boolean ignoresBatteryOptimisation() {
        android.os.PowerManager pm = (android.os.PowerManager) getSystemService(POWER_SERVICE);
        return pm != null && pm.isIgnoringBatteryOptimizations(getPackageName());
    }

    /** Android's own yes/no question; the list in Settings when it is already allowed or the question can't be shown. */
    void askToIgnoreBatteryOptimisation() {
        try {
            startActivity(ignoresBatteryOptimisation()
                    ? new Intent(android.provider.Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS)
                    : new Intent(android.provider.Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS,
                            Uri.parse("package:" + getPackageName())));
        } catch (ActivityNotFoundException e) {
            startActivity(new Intent(android.provider.Settings.ACTION_SETTINGS));
        }
    }

    @Override
    protected void onSaveInstanceState(Bundle out) {
        super.onSaveInstanceState(out);
        out.putInt("page", page);
    }

    @Override
    protected void onResume() {
        super.onResume();
        if (mirrorsPage == null) {
            return;
        }
        polling = true;
        main.removeCallbacks(poll);
        main.post(poll);
        if (pendingInstallVersion != null && Build.VERSION.SDK_INT >= 26 && getPackageManager().canRequestPackageInstalls()) {
            String version = pendingInstallVersion;
            pendingInstallVersion = null;
            installUpdate(version);
        }
    }

    @Override
    protected void onPause() {
        super.onPause();
        polling = false;
        main.removeCallbacks(poll);
        if (settingsPage != null) {
            settingsPage.saveTyped();
        }
    }

    @Override
    protected void onStop() {
        super.onStop();
        if (devicesPage != null && !isChangingConfigurations()) {
            devicesPage.left();
        }
    }

    @Override
    public void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        openFrom(intent);
    }

    /** The "new version" notification opens the app where the update can be installed. */
    private void openFrom(Intent intent) {
        if (settingsPage != null && intent != null && intent.getBooleanExtra(EXTRA_UPDATES, false)) {
            intent.removeExtra(EXTRA_UPDATES);
            openUpdates(false);
        }
    }

    /** Shows the Updates part of Settings, and asks GitHub right away when `check` is set. */
    void openUpdates(boolean check) {
        showPage(R.id.nav_settings);
        settingsPage.openUpdates();
        if (check) {
            checkForUpdate();
        }
    }

    @Override
    protected void onDestroy() {
        destroyed = true;
        if (askingBox != null) {
            askingBox.dismiss();
        }
        io.shutdown();
        if (devicesPage != null) {
            devicesPage.close();
        }
        super.onDestroy();
    }

    // ---------- running requests off the main thread ----------

    interface Job<T> {
        T run() throws Native.Failure;
    }

    /** Runs a request on a background thread; the result (or the error, as a message) comes back on screen. */
    <T> void background(Job<T> job, Consumer<T> done) {
        background(job, done, this::message);
    }

    <T> void background(Job<T> job, Consumer<T> done, Consumer<String> failed) {
        if (destroyed || io.isShutdown()) {
            return;
        }
        io.execute(() -> {
            try {
                T value = job.run();
                main.post(() -> {
                    if (!destroyed && done != null) {
                        done.accept(value);
                    }
                });
            } catch (Native.Failure f) {
                main.post(() -> {
                    if (!destroyed && failed != null) {
                        failed.accept(f.getMessage());
                    }
                });
            }
        });
    }

    /** Asks for the state now instead of waiting for the next tick. */
    void refresh() {
        if (pollInFlight) {
            return;
        }
        pollInFlight = true;
        background(() -> Native.requestObject("state", Native.args("view", true)), s -> {
            pollInFlight = false;
            onState(s);
        }, err -> pollInFlight = false);
    }

    private void onState(JSONObject s) {
        state = s;
        lastState = s;
        boolean busy = s.optBoolean("busy");
        String current = optString(s, "current");
        String next = optString(s, "next_check");
        String on = optString(s, "busy_on"); // the connected device that does it, when it isn't this one

        if (busy) {
            toolbar.setSubtitle((current != null ? "Checking " + current : "Checking…") + (on != null ? " on " + on : ""));
        } else if (s.optBoolean("creating")) {
            toolbar.setSubtitle("Creating a repo…");
        } else if (next != null) {
            toolbar.setSubtitle("Next check at " + next);
        } else {
            toolbar.setSubtitle(null);
        }
        showTopStatus(s);
        updateMenu();

        if (GitMirrorApp.quitIfDue(this, this, s)) {
            return; // the countdown ran out: nothing more to show
        }
        showSelfQuit(s);
        mirrorsPage.update(s);
        settingsPage.updateAccount(s);
        followUpdateDownload(s);
        if (page == R.id.nav_activity) {
            activityPage.update(s);
        } else if (page == R.id.nav_stats) {
            statsPage.tick();
        } else if (page == R.id.nav_devices) {
            devicesPage.tick();
        }
        updateSignInDialog(s);
        showAsking(s.optJSONObject("asking"));

        JSONObject notice = s.optJSONObject("notice");
        if (notice != null) {
            long id = notice.optLong("id");
            if (id > lastNoticeId) {
                lastNoticeId = id;
                message(notice.optString("text"));
            }
        }
    }

    /** Another device wants to connect to this one: its code, whichever page is open. */
    private void showAsking(JSONObject asking) {
        String code = optString(asking, "code");
        if (askingBox != null && !java.util.Objects.equals(code, askingCode)) {
            askingBox.dismiss();
            askingBox = null;
        }
        if (code == null || askingBox != null || code.equals(refusedCode)) {
            return;
        }
        askingCode = code;
        String name = asking.optString("name");
        TextView big = new TextView(this);
        big.setText(code);
        big.setGravity(android.view.Gravity.CENTER);
        big.setTypeface(android.graphics.Typeface.MONOSPACE, android.graphics.Typeface.BOLD);
        big.setTextSize(40);
        int pad = Math.round(16 * getResources().getDisplayMetrics().density);
        big.setPadding(pad, pad, pad, 0);
        askingBox = new MaterialAlertDialogBuilder(this)
                .setTitle(name + " wants to connect")
                .setMessage("Type this code on " + name + ". Connected devices can start checks here and change the mirror list.")
                .setView(big)
                .setCancelable(false)
                .setNegativeButton("Refuse", (d, w) -> {
                    refusedCode = code;
                    background(() -> Native.request("lan_refuse"), v -> refresh());
                })
                .show();
    }

    /** The one progress bar: what is being done right now, and how far along it is. */
    private void showTopStatus(JSONObject s) {
        boolean busy = s.optBoolean("busy");
        if (!busy && !s.optBoolean("creating")) {
            topStatus.setVisibility(View.GONE);
            return;
        }
        JSONObject progress = busy ? s.optJSONObject("progress") : null;
        String text = optString(progress, "label");
        if (text == null) {
            String current = optString(s, "current");
            text = !busy ? "Creating the repo on GitHub…" : current != null ? "Checking " + current + "…" : "Checking your mirrors…";
        }
        String on = busy ? optString(s, "busy_on") : null;
        if (on != null) {
            text = on + ": " + text;
        }
        if (s.optBoolean("metered")) {
            text += " · Metered";
        }
        if (s.optBoolean("battery_saver")) {
            text += " · Battery saver";
        }
        topAction.setText(text);
        topStatus.setVisibility(View.VISIBLE);

        // The indicator only changes between known and unknown length while it is not drawn
        boolean unknown = progress == null || progress.isNull("frac");
        if (unknown != topProgress.isIndeterminate()) {
            topProgress.setVisibility(View.INVISIBLE);
            topProgress.setIndeterminate(unknown);
            topProgress.setVisibility(View.VISIBLE);
        }
        if (!unknown) {
            topProgress.setProgressCompat((int) Math.round(progress.optDouble("frac", 0) * 100), true);
        }
    }

    // ---------- "Quit after the next check" ----------

    /** While the countdown runs, a message that stays on screen says so and offers to cancel. */
    private void showSelfQuit(JSONObject s) {
        JSONObject q = s.optJSONObject("self_quit");
        if (q == null || q.isNull("seconds_left")) {
            if (quitBar != null) {
                quitBar.dismiss();
                quitBar = null;
            }
            return;
        }
        String text = "Git Mirror shuts down in " + q.optLong("seconds_left") + " s, as you asked.";
        if (quitBar != null && quitBar.isShownOrQueued()) {
            quitBar.setText(text); // another message may have taken its place; then it is made again below
            return;
        }
        quitBar = Snackbar.make(content, text, Snackbar.LENGTH_INDEFINITE).setAction("Cancel", v -> cancelSelfQuit());
        if (fab.isShown()) {
            quitBar.setAnchorView(fab);
        }
        quitBar.show();
    }

    /** Cancel: stay open, and "Quit after the next check" goes back to off. */
    void cancelSelfQuit() {
        background(() -> Native.request("cancel_self_quit"), v -> {
            message("Staying open. “Quit after the next check” is off again.");
            refresh();
        });
    }

    // ---------- pages and the toolbar ----------

    private void showPage(int id) {
        if (page == R.id.nav_devices && id != page) {
            devicesPage.left();
        }
        page = id;
        if (id != R.id.nav_mirrors) {
            mirrorsPage.stopSelecting();
        }
        mirrorsPage.root.setVisibility(id == R.id.nav_mirrors ? View.VISIBLE : View.GONE);
        activityPage.root.setVisibility(id == R.id.nav_activity ? View.VISIBLE : View.GONE);
        statsPage.root.setVisibility(id == R.id.nav_stats ? View.VISIBLE : View.GONE);
        settingsPage.root.setVisibility(id == R.id.nav_settings ? View.VISIBLE : View.GONE);
        devicesPage.root.setVisibility(id == R.id.nav_devices ? View.VISIBLE : View.GONE);
        syncNav(id);
        if (id == R.id.nav_mirrors) {
            fab.show();
        } else {
            fab.hide();
        }
        if (id == R.id.nav_activity) {
            activityPage.update(state);
        } else if (id == R.id.nav_stats) {
            statsPage.load();
        } else if (id == R.id.nav_settings) {
            settingsPage.load();
        } else if (id == R.id.nav_devices) {
            devicesPage.load();
        }
        updateMenu();
    }

    /** Keeps the bottom bar and the rail on the same page without either one re-triggering showPage. */
    private void syncNav(int id) {
        navSyncing = true;
        try {
            if (nav.getSelectedItemId() != id) {
                nav.setSelectedItemId(id);
            }
            if (rail.getSelectedItemId() != id) {
                rail.setSelectedItemId(id);
            }
        } finally {
            navSyncing = false;
        }
    }

    // ---------- adapting to the screen (the activity handles rotation itself, so this runs on every change) ----------

    @Override
    public void onConfigurationChanged(Configuration newConfig) {
        super.onConfigurationChanged(newConfig);
        if (mirrorsPage != null) {
            applyLayoutMode();
        }
    }

    /**
     * Wide screens (any phone on its side, tablets) swap the bottom bar for a rail on the left, which
     * gives the height back to the content. Cards go into columns, and a short screen gets a small button.
     */
    private void applyLayoutMode() {
        Configuration c = getResources().getConfiguration();
        boolean wide = c.screenWidthDp >= 600;
        boolean shortScreen = c.screenHeightDp < 480;
        rail.setVisibility(wide ? View.VISIBLE : View.GONE);
        nav.setVisibility(wide ? View.GONE : View.VISIBLE);
        if (shortScreen) {
            fab.shrink();
        } else {
            fab.extend();
        }
        int contentDp = c.screenWidthDp - (wide ? 80 : 0);
        mirrorsPage.setColumns(Math.max(1, Math.min(3, contentDp / 360)));
    }

    /** Stops a scrolling page's content stretching across a wide screen: it stays centred, at most maxDp wide. */
    private static void limitWidth(View scroll, int maxDp) {
        if (!(scroll instanceof ViewGroup) || ((ViewGroup) scroll).getChildCount() == 0) {
            return;
        }
        View inner = ((ViewGroup) scroll).getChildAt(0);
        int max = Math.round(maxDp * scroll.getResources().getDisplayMetrics().density);
        scroll.addOnLayoutChangeListener((v, l, t, r, b, ol, ot, or, ob) -> {
            int pad = Math.max(0, ((r - l) - max) / 2);
            if (inner.getPaddingLeft() != pad || inner.getPaddingRight() != pad) {
                inner.setPadding(pad, inner.getPaddingTop(), pad, inner.getPaddingBottom());
            }
        });
    }

    /** Called by the mirror list whenever the ticked mirrors change. */
    void selectionChanged() {
        updateMenu();
    }

    boolean devicesInTab() {
        return getSharedPreferences("ui", MODE_PRIVATE).getBoolean("devices_tab", true);
    }

    /** "Devices" is a tab or an entry of the menu, as chosen in Settings. */
    void applyDevicesTab() {
        boolean tab = devicesInTab();
        nav.getMenu().findItem(R.id.nav_devices).setVisible(tab);
        rail.getMenu().findItem(R.id.nav_devices).setVisible(tab);
        updateMenu();
    }

    private void updateMenu() {
        Menu menu = toolbar.getMenu();
        menu.findItem(R.id.action_devices).setVisible(!devicesInTab() && !(page == R.id.nav_mirrors && mirrorsPage.isSelecting()));
        boolean busy = state != null && state.optBoolean("busy");
        boolean onActivity = page == R.id.nav_activity;
        boolean onMirrors = page == R.id.nav_mirrors;
        boolean selecting = onMirrors && mirrorsPage.isSelecting();
        int picked = selecting ? mirrorsPage.selectedCount() : 0;

        menu.findItem(R.id.action_check).setVisible(!selecting && !busy && (onMirrors || onActivity));
        menu.findItem(R.id.action_stop).setVisible(!selecting && busy);
        menu.findItem(R.id.action_check_code).setVisible(!selecting && !busy && (onMirrors || onActivity));
        menu.findItem(R.id.action_check_releases).setVisible(!selecting && !busy && (onMirrors || onActivity));
        menu.findItem(R.id.action_clear_log).setVisible(onActivity);
        menu.findItem(R.id.action_quit).setVisible(!selecting);
        MenuItem after = menu.findItem(R.id.action_quit_after);
        after.setVisible(!selecting);
        after.setTitle(quitArmed() ? "Don't quit after the check" : busy ? "Quit after this check" : "Quit after next check");
        menu.findItem(R.id.action_select).setVisible(!selecting && onMirrors && mirrorsPage.mirrorCount() > 1);
        menu.findItem(R.id.action_select_all).setVisible(selecting);
        menu.findItem(R.id.action_invert_selection).setVisible(selecting);
        MenuItem disable = menu.findItem(R.id.action_disable_selected);
        disable.setVisible(selecting);
        disable.setEnabled(picked > 0);
        MenuItem remove = menu.findItem(R.id.action_remove_selected);
        remove.setVisible(selecting);
        remove.setEnabled(picked > 0);

        // While picking mirrors the toolbar turns into a "N selected" bar with an X to leave it
        toolbar.setTitle(selecting ? (picked == 0 ? "Select mirrors" : picked + " selected") : "Git Mirror");
        if (selecting) {
            toolbar.setNavigationIcon(R.drawable.ic_close);
            toolbar.setNavigationContentDescription("Stop selecting");
            fab.hide();
        } else {
            toolbar.setNavigationIcon(null);
            if (onMirrors) {
                fab.show();
            }
        }
    }

    private boolean quitArmed() {
        JSONObject q = state == null ? null : state.optJSONObject("self_quit");
        return q != null && q.optBoolean("armed");
    }

    private boolean onMenuItem(MenuItem item) {
        int id = item.getItemId();
        if (id == R.id.action_check) {
            checkNow(null);
        } else if (id == R.id.action_check_code) {
            checkOnly(null, "code");
        } else if (id == R.id.action_check_releases) {
            checkOnly(null, "releases");
        } else if (id == R.id.action_stop) {
            background(() -> Native.request("stop"), v -> message("Stopping after the current file…"));
        } else if (id == R.id.action_select) {
            mirrorsPage.startSelecting(null);
        } else if (id == R.id.action_select_all) {
            mirrorsPage.selectAll();
        } else if (id == R.id.action_invert_selection) {
            mirrorsPage.invertSelection();
        } else if (id == R.id.action_disable_selected) {
            mirrorsPage.disableSelected();
        } else if (id == R.id.action_remove_selected) {
            mirrorsPage.removeSelected();
        } else if (id == R.id.action_clear_log) {
            activityPage.clear();
        } else if (id == R.id.action_devices) {
            showPage(R.id.nav_devices);
        } else if (id == R.id.action_quit_after) {
            if (quitArmed()) {
                cancelSelfQuit();
            } else {
                background(() -> Native.request("self_quit", Native.args("on", true)), v -> {
                    message(state != null && state.optBoolean("busy")
                            ? "Git Mirror will quit after this check."
                            : "Git Mirror will quit after the next check.");
                    refresh();
                });
            }
        } else if (id == R.id.action_quit) {
            confirmQuit();
        } else {
            return false;
        }
        return true;
    }

    // ---------- checking ----------

    /** Checks every mirror (dst == null) or one. On a metered connection, asks first when the user wants that. */
    void checkNow(String dst) {
        checkSomewhere(dst, "");
    }

    /** parts: "code" (source only) or "releases". */
    void checkOnly(String dst, String parts) {
        checkSomewhere(dst, parts);
    }

    /**
     * While other devices are connected, asks where the check should run. When one is already running, the new one
     * joins it on that device, so that two devices never work on the same repo.
     */
    private void checkSomewhere(String dst, String parts) {
        org.json.JSONArray linked = state == null ? null : state.optJSONArray("linked");
        if (linked == null || linked.length() == 0) {
            check(dst, parts, false, false, false);
            return;
        }
        if (state.optBoolean("busy")) {
            for (int i = 0; optString(state, "busy_on") != null && i < linked.length(); i++) {
                if (linked.optJSONObject(i).optBoolean("busy")) {
                    checkThere(linked.optJSONObject(i), dst, parts);
                    return;
                }
            }
            check(dst, parts, false, false, false);
            return;
        }
        CharSequence[] names = new CharSequence[linked.length() + 1];
        names[0] = "This device (" + state.optString("this_name") + ")";
        for (int i = 0; i < linked.length(); i++) {
            names[i + 1] = linked.optJSONObject(i).optString("name");
        }
        new MaterialAlertDialogBuilder(this)
                .setTitle("Where should this check run?")
                .setItems(names, (d, which) -> {
                    if (which == 0) {
                        check(dst, parts, false, false, false);
                    } else {
                        checkThere(linked.optJSONObject(which - 1), dst, parts);
                    }
                })
                .setNegativeButton("Cancel", null)
                .show();
    }

    private void checkThere(JSONObject device, String dst, String parts) {
        JSONObject args = Native.args("id", device.optString("id"), "parts", parts);
        if (dst != null) {
            try {
                args.put("dst", dst);
            } catch (org.json.JSONException e) {
                throw new IllegalArgumentException(e);
            }
        }
        background(() -> Native.request("check_on", args), v -> {
            message("Asked " + device.optString("name") + " to check. You can follow it here.");
            refresh();
        });
    }

    /** Changing a repo needs this device's own GitHub account. */
    boolean canResolve() {
        return state != null && state.optBoolean("token_set");
    }

    /** The user agreed to delete what is in `dst`: copies the source over it. `force` goes ahead on metered or low battery. */
    void replaceDestination(String dst, boolean force) {
        background(() -> Native.requestObject("replace_dst", Native.args("dst", dst, "force", force)), r -> {
            boolean metered = r.optBoolean("metered");
            if (metered || r.optBoolean("battery_saver")) {
                new MaterialAlertDialogBuilder(this)
                        .setTitle(metered ? "You're on a metered connection" : "Battery saver is on")
                        .setMessage("Replacing " + dst + " may upload a lot. Go ahead anyway?")
                        .setPositiveButton("Go ahead", (d, w) -> replaceDestination(dst, true))
                        .setNegativeButton("Not now", null)
                        .show();
            } else {
                message("Replacing what is in " + dst + "…");
                refresh();
            }
        });
    }

    private void check(String dst, String parts, boolean force, boolean limited, boolean ignoreBattery) {
        String method = dst == null ? "check_now" : "check_one";
        JSONObject args = Native.args("force", force, "limited", limited, "ignore_battery", ignoreBattery, "parts", parts);
        if (dst != null) {
            try {
                args.put("dst", dst);
            } catch (org.json.JSONException e) {
                throw new IllegalArgumentException(e);
            }
        }
        background(() -> Native.requestObject(method, args), r -> {
            if (r.optBoolean("metered")) {
                MaterialAlertDialogBuilder ask = new MaterialAlertDialogBuilder(this)
                        .setTitle("You're on a metered connection")
                        .setMessage("A check may download and upload a lot over mobile data or metered Wi-Fi. What should it do?")
                        .setPositiveButton("Check everything", (d, w) -> check(dst, parts, true, false, false))
                        .setNegativeButton("Not now", null);
                if (r.optBoolean("can_limit")) {
                    ask.setNeutralButton("Allowed parts only", (d, w) -> check(dst, parts, false, true, false));
                }
                ask.show();
            } else if (r.optBoolean("battery_saver")) {
                new MaterialAlertDialogBuilder(this)
                        .setTitle("Battery saver is on")
                        .setMessage("You asked Git Mirror to hold back while battery saver is on. A check uses the network and the processor for a while. Check anyway?")
                        .setPositiveButton("Check anyway", (d, w) -> check(dst, parts, !limited, limited, true))
                        .setNegativeButton("Not now", null)
                        .show();
            } else {
                refresh();
            }
        }, err -> {
            if (state != null && !state.optBoolean("token_set")) {
                messageWithAction(err, "Connect", v -> connectAccount());
            } else {
                message(err);
            }
        });
    }

    // ---------- the GitHub account ----------

    /** Sign in with GitHub when this build supports it, otherwise ask for a token. */
    void connectAccount() {
        if (state != null && state.optBoolean("sign_in_available")) {
            startSignIn();
        } else {
            showTokenDialog();
        }
    }

    void startSignIn() {
        background(() -> Native.request("sign_in"), v -> {
            signInSeenActive = false;
            showSignInDialog();
            refresh();
        });
    }

    private void showSignInDialog() {
        if (signInDialog != null && signInDialog.isShowing()) {
            return;
        }
        View view = LayoutInflater.from(this).inflate(R.layout.dialog_sign_in, null);
        signInDialog = new MaterialAlertDialogBuilder(this)
                .setTitle("Sign in with GitHub")
                .setView(view)
                .setCancelable(false)
                .setNegativeButton("Cancel", (d, w) -> background(() -> Native.request("cancel_sign_in"), v -> refresh()))
                .show();
        view.findViewById(R.id.sign_in_open).setOnClickListener(v -> {
            String code = state == null ? null : optString(state, "sign_in_code");
            String uri = state == null ? null : optString(state, "sign_in_uri");
            if (code != null) {
                copy("GitHub sign-in code", code);
            }
            openUrl(uri != null ? uri : "https://github.com/login/device");
        });
    }

    private void updateSignInDialog(JSONObject s) {
        if (signInDialog == null || !signInDialog.isShowing()) {
            return;
        }
        String phase = s.optString("sign_in", "idle");
        if (!phase.equals("idle")) {
            signInSeenActive = true;
        }
        View v = signInDialog.findViewById(R.id.sign_in_message);
        if (v == null) {
            return;
        }
        TextView msg = (TextView) v;
        CircularProgressIndicator spinner = signInDialog.findViewById(R.id.sign_in_spinner);
        TextView code = signInDialog.findViewById(R.id.sign_in_code);
        Button open = signInDialog.findViewById(R.id.sign_in_open);
        TextView hint = signInDialog.findViewById(R.id.sign_in_hint);

        if (phase.equals("waiting")) {
            spinner.setVisibility(View.GONE);
            code.setVisibility(View.VISIBLE);
            open.setVisibility(View.VISIBLE);
            hint.setVisibility(View.VISIBLE);
            code.setText(optString(s, "sign_in_code"));
            msg.setText("Enter this code on GitHub:");
        } else if (phase.equals("idle") && signInSeenActive) {
            signInDialog.dismiss();
            signInDialog = null;
            String error = optString(s, "sign_in_error");
            if (error != null) {
                new MaterialAlertDialogBuilder(this)
                        .setTitle("Sign-in didn't finish")
                        .setMessage(error)
                        .setPositiveButton("Try again", (d, w) -> startSignIn())
                        .setNeutralButton("Use a token", (d, w) -> showTokenDialog())
                        .setNegativeButton("Close", null)
                        .show();
            } else {
                message("Signed in. Checking your mirrors now.");
            }
        }
    }

    void showTokenDialog() {
        View view = LayoutInflater.from(this).inflate(R.layout.dialog_token, null);
        TextInputLayout layout = view.findViewById(R.id.token_layout);
        TextInputEditText input = view.findViewById(R.id.token_input);
        view.findViewById(R.id.token_open).setOnClickListener(v -> openUrl(TOKEN_PAGE));
        view.findViewById(R.id.token_paste).setOnClickListener(v -> {
            String text = clipboardText();
            if (text == null || text.trim().isEmpty()) {
                layout.setError("The clipboard is empty. Copy the token on GitHub first.");
            } else {
                input.setText(text.trim());
                layout.setError(null);
            }
        });
        AlertDialog dialog = new MaterialAlertDialogBuilder(this)
                .setTitle("Use a personal access token")
                .setView(view)
                .setPositiveButton("Save", null)
                .setNegativeButton("Cancel", null)
                .show();
        dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(v -> {
            String token = input.getText() == null ? "" : input.getText().toString().trim();
            if (token.isEmpty()) {
                layout.setError("Paste the token here first.");
                return;
            }
            background(() -> Native.request("use_token", Native.args("token", token)), r -> {
                dialog.dismiss();
                message("Token saved. Checking it with GitHub…");
                refresh();
            }, layout::setError);
        });
    }

    void signOut() {
        new MaterialAlertDialogBuilder(this)
                .setTitle("Sign out?")
                .setMessage("Git Mirror forgets your GitHub sign-in on this device and stops copying until you connect again. Your mirrors stay in the list.")
                .setPositiveButton("Sign out", (d, w) -> background(() -> Native.request("sign_out"), v -> refresh()))
                .setNegativeButton("Cancel", null)
                .show();
    }

    // ---------- adding a mirror ----------

    /** The saved users and organizations, cleaned up the same way the engine does it. */
    static java.util.List<String> owners(String raw) {
        java.util.List<String> out = new java.util.ArrayList<>();
        for (String part : raw.split("[,\\s]+")) {
            String o = part.startsWith("@") ? part.substring(1) : part;
            if (o.matches("[A-Za-z0-9-]+") && out.stream().noneMatch(o::equalsIgnoreCase)) {
                out.add(o);
            }
        }
        return out;
    }

    private static final String CUSTOM_OWNER = "Custom (type owner/repo)";

    private void showAddMirror() {
        background(() -> Native.requestObject("settings"), settings -> showAddMirror(settings));
    }

    private void showAddMirror(JSONObject settings) {
        View view = LayoutInflater.from(this).inflate(R.layout.dialog_add_mirror, null);
        TextInputLayout srcLayout = view.findViewById(R.id.add_src_layout);
        TextInputLayout dstLayout = view.findViewById(R.id.add_dst_layout);
        TextInputEditText src = view.findViewById(R.id.add_src);
        TextInputEditText dst = view.findViewById(R.id.add_dst);
        MaterialCheckBox create = view.findViewById(R.id.add_create);
        MaterialCheckBox priv = view.findViewById(R.id.add_private);
        MaterialCheckBox issues = view.findViewById(R.id.add_issues);

        String login = state == null ? null : optString(state, "login");
        priv.setChecked(settings.optBoolean("new_private"));

        // The default owner first, then the signed-in account, then the other saved ones
        java.util.List<String> choices = new java.util.ArrayList<>();
        java.util.List<String> all = new java.util.ArrayList<>();
        all.add(settings.optString("default_owner"));
        all.add(login == null ? "" : login);
        all.addAll(owners(settings.optString("dst_owners")));
        for (String o : all) {
            if (!o.isEmpty() && choices.stream().noneMatch(o::equalsIgnoreCase)) {
                choices.add(o);
            }
        }
        choices.add(CUSTOM_OWNER);
        android.widget.AutoCompleteTextView owner = view.findViewById(R.id.add_owner);
        owner.setAdapter(new android.widget.ArrayAdapter<>(this, android.R.layout.simple_list_item_1, choices));
        String[] picked = {choices.get(0).equals(CUSTOM_OWNER) ? null : choices.get(0)};
        owner.setText(choices.get(0), false);
        dstLayout.setHint(picked[0] == null ? "Owner/repo" : "Repo name");
        owner.setOnItemClickListener((parent, v, position, id) -> {
            String before = picked[0];
            picked[0] = choices.get(position).equals(CUSTOM_OWNER) ? null : choices.get(position);
            String typed = text(dst);
            if (picked[0] != null) {
                dst.setText(typed.substring(typed.indexOf('/') + 1));
            } else if (before != null && !typed.isEmpty() && !typed.contains("/")) {
                dst.setText(before + "/" + typed);
            }
            dstLayout.setHint(picked[0] == null ? "Owner/repo" : "Repo name");
        });

        boolean[] dstTyped = {false};
        src.addTextChangedListener(new SimpleWatcher(text -> {
            srcLayout.setError(null);
            String name = repoName(text);
            if (!dstTyped[0] && name != null) {
                dst.setText(picked[0] != null || login == null ? name : login + "/" + name);
            }
        }));
        dst.addTextChangedListener(new SimpleWatcher(text -> {
            dstLayout.setError(null);
            if (dst.hasFocus()) {
                dstTyped[0] = true;
            }
        }));
        create.setOnCheckedChangeListener((b, on) -> priv.setEnabled(on));

        AlertDialog dialog = new MaterialAlertDialogBuilder(this)
                .setTitle("Add a mirror")
                .setView(view)
                .setPositiveButton("Add", null)
                .setNegativeButton("Cancel", null)
                .show();
        dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(v -> {
            String s = text(src);
            String typed = text(dst);
            String d = typed.isEmpty() || typed.contains("/") || picked[0] == null ? typed : picked[0] + "/" + typed;
            if (s.isEmpty()) {
                srcLayout.setError("Where should releases be copied from?");
                return;
            }
            if (d.isEmpty()) {
                dstLayout.setError("Which repo should they go into?");
                return;
            }
            JSONObject args = Native.args("src", s, "dst", d, "issues", issues.isChecked(),
                    "create", create.isChecked(), "private", priv.isChecked());
            background(() -> Native.requestObject("add_mirror", args), r -> {
                dialog.dismiss();
                if (r.optBoolean("pending")) {
                    message("Setting up " + d + " on GitHub…");
                } else {
                    message("Added " + d + ".");
                    if (state != null && state.optBoolean("token_set")) {
                        checkNow(d);
                    }
                }
                refresh();
            }, err -> dstLayout.setError(err));
        });
    }

    /** The repo name at the end of "owner/repo" or a link, or null. */
    private static String repoName(String src) {
        String s = src.trim();
        while (s.endsWith("/")) {
            s = s.substring(0, s.length() - 1);
        }
        if (s.endsWith(".git")) {
            s = s.substring(0, s.length() - 4);
        }
        int slash = s.lastIndexOf('/');
        if (slash < 0 || slash == s.length() - 1) {
            return null;
        }
        String name = s.substring(slash + 1);
        if (name.startsWith("rad%3A") || name.startsWith("rad:")) {
            return null; // a Radicle id says nothing about what the repo is called
        }
        return name.matches("[A-Za-z0-9._-]+") ? name : null;
    }

    // ---------- updates ----------

    static final String RELEASES_PAGE = "https://github.com/saad1430/git-mirror/releases";

    /** Set when the user taps Update: once the download is done the install prompt opens by itself. */
    private String autoInstallVersion;
    /** Set while the user is in Android's "allow installs" screen; the install continues when they come back. */
    private String pendingInstallVersion;

    /**
     * The update button. Downloads the APK inside the app, or, when it was downloaded before and the user
     * skipped the install, installs that same file again without downloading it twice.
     */
    void updateAction(JSONObject update) {
        String version = optString(update, "version");
        String url = optString(update, "download");
        if (version == null) {
            return;
        }
        if (url == null) {
            String page = optString(update, "page");
            openUrl(page != null ? page : RELEASES_PAGE);
            return;
        }
        switch (ApkUpdater.state(this, version)) {
            case DOWNLOADING:
                return;
            case READY:
                installUpdate(version);
                return;
            default:
                autoInstallVersion = version;
                ApkUpdater.download(this, version, url);
                message("Downloading Git Mirror " + version + "…");
                refresh();
        }
    }

    /** Called with every state update: opens the installer as soon as a requested download has finished. */
    private void followUpdateDownload(JSONObject s) {
        JSONObject update = s.optJSONObject("update");
        String version = update == null ? null : optString(update, "version");
        if (autoInstallVersion == null || version == null || !version.equals(autoInstallVersion)) {
            return;
        }
        switch (ApkUpdater.state(this, version)) {
            case READY:
                autoInstallVersion = null;
                installUpdate(version);
                break;
            case FAILED:
                autoInstallVersion = null;
                message(ApkUpdater.failure());
                break;
            default:
        }
    }

    /** Opens Android's installer for the downloaded file. */
    void installUpdate(String version) {
        java.io.File apk = ApkUpdater.readyFile(this, version);
        if (apk == null) {
            message("The downloaded file is gone. Tap Update to download it again.");
            return;
        }
        if (Build.VERSION.SDK_INT >= 26 && !getPackageManager().canRequestPackageInstalls()) {
            pendingInstallVersion = version;
            new MaterialAlertDialogBuilder(this)
                    .setTitle("Allow installing updates")
                    .setMessage("Android needs your permission before Git Mirror can install its own updates. On the next screen "
                            + "allow it for Git Mirror, then come back; the install continues from there. The downloaded file is kept.")
                    .setPositiveButton("Open settings", (d, w) -> {
                        try {
                            startActivity(new Intent(android.provider.Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
                                    Uri.parse("package:" + getPackageName())));
                        } catch (ActivityNotFoundException e) {
                            pendingInstallVersion = null;
                            message("Allow Git Mirror to install unknown apps in system settings, then tap Install again.");
                        }
                    })
                    .setNegativeButton("Not now", (d, w) -> pendingInstallVersion = null)
                    .show();
            return;
        }
        Uri uri = androidx.core.content.FileProvider.getUriForFile(this, getPackageName() + ".files", apk);
        Intent install = new Intent(Intent.ACTION_VIEW)
                .setDataAndType(uri, "application/vnd.android.package-archive")
                .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
        // The URI has to be in the clip data as well, or the installer is not granted permission to read the file.
        install.setClipData(ClipData.newRawUri("", uri));
        try {
            startActivity(install);
        } catch (ActivityNotFoundException e) {
            message("This phone has no installer for the update file.");
        }
    }

    boolean isUpdateDismissed(String version) {
        return version.equals(getSharedPreferences("ui", MODE_PRIVATE).getString("update_dismissed", null));
    }

    /** Hides the update for good (until a newer version or a manual check) and removes the downloaded file. */
    void dismissUpdate(String version) {
        autoInstallVersion = null;
        pendingInstallVersion = null;
        ApkUpdater.discard(this);
        getSharedPreferences("ui", MODE_PRIVATE).edit().putString("update_dismissed", version).apply();
    }

    void checkForUpdate() {
        getSharedPreferences("ui", MODE_PRIVATE).edit().remove("update_dismissed").apply();
        background(() -> Native.request("check_update"), v -> refresh());
    }

    // ---------- the kill switch ----------

    void confirmQuit() {
        new MaterialAlertDialogBuilder(this)
                .setIcon(R.drawable.ic_power)
                .setTitle("Shut down Git Mirror?")
                .setMessage("This stops any running check, ends the background service and closes the app. Nothing is checked until you open Git Mirror again.")
                .setPositiveButton("Shutdown", (d, w) -> {
                    message("Shutting down Git Mirror…");
                    GitMirrorApp.quit(this, this);
                })
                .setNegativeButton("Cancel", null)
                .show();
    }

    // ---------- small helpers ----------

    void message(String text) {
        if (text == null || text.isEmpty() || destroyed) {
            return;
        }
        Snackbar bar = Snackbar.make(content, text, text.length() > 80 ? Snackbar.LENGTH_LONG : Snackbar.LENGTH_SHORT);
        if (fab.isShown()) {
            bar.setAnchorView(fab);
        }
        bar.setTextMaxLines(6);
        bar.show();
    }

    void messageWithAction(String text, String action, View.OnClickListener onClick) {
        Snackbar bar = Snackbar.make(content, text, Snackbar.LENGTH_LONG).setAction(action, onClick);
        if (fab.isShown()) {
            bar.setAnchorView(fab);
        }
        bar.show();
    }

    void openUrl(String url) {
        try {
            startActivity(new Intent(Intent.ACTION_VIEW, Uri.parse(url)));
        } catch (ActivityNotFoundException e) {
            copy("Link", url);
            message("No browser found. The link was copied instead.");
        }
    }

    void share(String subject, String text) {
        Intent send = new Intent(Intent.ACTION_SEND)
                .setType("text/plain")
                .putExtra(Intent.EXTRA_SUBJECT, subject)
                .putExtra(Intent.EXTRA_TEXT, text);
        try {
            startActivity(Intent.createChooser(send, subject));
        } catch (ActivityNotFoundException e) {
            copy(subject, text);
            message("Copied to the clipboard.");
        }
    }

    void copy(String label, String text) {
        ClipboardManager cm = (ClipboardManager) getSystemService(Context.CLIPBOARD_SERVICE);
        if (cm != null) {
            cm.setPrimaryClip(ClipData.newPlainText(label, text));
        }
    }

    String clipboardText() {
        ClipboardManager cm = (ClipboardManager) getSystemService(Context.CLIPBOARD_SERVICE);
        if (cm == null || !cm.hasPrimaryClip() || cm.getPrimaryClip() == null || cm.getPrimaryClip().getItemCount() == 0) {
            return null;
        }
        CharSequence text = cm.getPrimaryClip().getItemAt(0).coerceToText(this);
        return text == null ? null : text.toString();
    }

    static String text(TextView view) {
        return view.getText() == null ? "" : view.getText().toString().trim();
    }

    /** A string field, or null when it is missing or JSON null. */
    static String optString(JSONObject o, String key) {
        if (o == null || o.isNull(key)) {
            return null;
        }
        String s = o.optString(key, null);
        return s == null || s.isEmpty() ? null : s;
    }

    static final class SimpleWatcher implements TextWatcher {
        private final Consumer<String> changed;

        SimpleWatcher(Consumer<String> changed) {
            this.changed = changed;
        }

        @Override
        public void beforeTextChanged(CharSequence s, int start, int count, int after) {}

        @Override
        public void onTextChanged(CharSequence s, int start, int before, int count) {}

        @Override
        public void afterTextChanged(Editable s) {
            changed.accept(s.toString());
        }
    }
}
