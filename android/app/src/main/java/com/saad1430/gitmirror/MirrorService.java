package com.saad1430.gitmirror;

import android.app.AlarmManager;
import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.os.Build;
import android.os.Handler;
import android.os.HandlerThread;
import android.os.IBinder;
import android.os.Looper;
import android.os.PowerManager;
import android.widget.Toast;

import androidx.core.app.NotificationCompat;
import androidx.core.content.ContextCompat;

import org.json.JSONArray;
import org.json.JSONObject;

/**
 * Does no mirroring itself. While it runs, Android keeps the app's process alive, so the mirroring
 * engine (a thread inside the Rust library) can keep checking on schedule with the screen off.
 * It keeps its notification up to date with what the engine is doing right now, offers "Check now"
 * and "Shutdown" there, and keeps the phone awake while a check runs and wakes it when one is due.
 */
public class MirrorService extends Service {
    private static final String CHANNEL_ID = "mirroring";
    private static final String ACTION_STOP = "com.saad1430.gitmirror.STOP";
    private static final String ACTION_CHECK = "com.saad1430.gitmirror.CHECK_NOW";
    private static final String ACTION_ALARM = "com.saad1430.gitmirror.CHECK_DUE";
    private static final String ACTION_KEEP = "com.saad1430.gitmirror.KEEP_RUNNING";
    private static final int NOTIFICATION_ID = 1;
    private static final int FAILURE_ID = 2;
    private static final String FAILURE_CHANNEL_ID = "failures";
    private static final int UPDATE_ID = 3;
    private static final String UPDATE_CHANNEL_ID = "updates";
    /** While a check runs: if the process is ended mid-check, the alarm brings it back after about this long. */
    private static final long WATCHDOG_MS = 15 * 60 * 1000;
    private long lastFailure;
    /** How often the notification is refreshed while a check is running, with the screen on and off. */
    private static final long BUSY_MS = 2000;
    private static final long BUSY_DARK_MS = 15 * 1000;
    /** While nothing runs the engine says when something changed (see watchForChanges); this is only a safety net. */
    private static final long IDLE_MS = 30 * 60 * 1000;
    /** Until the engine has started there is nothing that could say so. */
    private static final long STARTING_MS = 5000;
    /** While "Quit after the next check" counts down, so the seconds shown are right and it ends on time. */
    private static final long CLOSING_MS = 1000;
    /** The longest the phone is kept awake without the service renewing it (it renews every refresh while busy). */
    private static final long BUSY_WAKE_MS = 3 * 60 * 1000;
    /** How long an alarm keeps the phone awake: time for the engine to start the check that is due. */
    private static final long ALARM_WAKE_MS = 20 * 1000;

    private static PowerManager.WakeLock wakeLock;
    /** True while a MirrorService exists in this process: an alarm that outlived the process must not act. */
    private static volatile boolean running;

    private NotificationManager manager;
    private PendingIntent openIntent;
    private PendingIntent stopIntent;
    private PendingIntent checkIntent;
    private PendingIntent alarmIntent;
    private PendingIntent keepIntent;
    private volatile Thread watcher;
    private HandlerThread thread;
    private volatile Handler handler;
    private volatile boolean foreground;
    private volatile boolean destroyed;
    /** What the notification shows now, so it is only rebuilt when something changed. */
    private volatile String shownTitle;
    private volatile String shownText;
    private volatile int shownProgress = -2;
    private volatile boolean shownBusy;
    private volatile boolean shownClosing;
    /** The moment the alarm is set for (milliseconds since 1970), 0 for none. */
    private long alarmAt;
    /** The phone is being kept awake because a check is running (as opposed to the short hold after an alarm). */
    private boolean awakeForCheck;

    public static void start(Context context) {
        ContextCompat.startForegroundService(context, new Intent(context, MirrorService.class));
    }

    /** False once the user pressed Shutdown: then neither alarms nor a reboot bring the service back. */
    static boolean wanted(Context context) {
        return context.getSharedPreferences("service", MODE_PRIVATE).getBoolean("wanted", false);
    }

    static void setWanted(Context context, boolean on) {
        context.getSharedPreferences("service", MODE_PRIVATE).edit().putBoolean("wanted", on).commit();
    }

    /** Starts the service from the background. Android refuses that unless battery optimisation is off for the app. */
    static void revive(Context context, String action) {
        try {
            ContextCompat.startForegroundService(context, new Intent(context, MirrorService.class).setAction(action));
        } catch (RuntimeException refused) {
            android.util.Log.w("git-mirror", "Android did not allow the service to restart", refused);
        }
    }

    /**
     * Called by the alarm: keep the processor running for a moment so a due check can start, and tell the engine to
     * look at the clock. If Android had ended the app in the meantime, this is also what brings the service back.
     */
    static void onAlarm(Context context) {
        if (!GitMirrorApp.engineStarted() || GitMirrorApp.isQuitting() || !wanted(context)) {
            return;
        }
        holdAwake(context, ALARM_WAKE_MS);
        wakeEngine();
        if (!running) {
            revive(context, ACTION_ALARM);
        }
    }

    /** The engine looks at the clock now, and a watcher that waits for a change stops waiting. */
    private static void wakeEngine() {
        if (!GitMirrorApp.engineStarted() || GitMirrorApp.startError != null) {
            return;
        }
        try {
            Native.request("wake");
        } catch (Native.Failure ignored) {
            // it looks by itself within a minute
        }
    }

    /**
     * Refreshes the notification when the engine says that something changed, so that an idle app does nothing at
     * all. The thread sleeps inside the engine in between, which costs no battery.
     */
    private void watchForChanges() {
        if (watcher != null) {
            return;
        }
        watcher = new Thread(() -> {
            long seen = 0;
            while (!destroyed) {
                try {
                    Object now = Native.request("wait_change", Native.args("seen", seen, "secs", IDLE_MS / 1000));
                    long next = now instanceof Number ? ((Number) now).longValue() : seen;
                    if (next != seen) {
                        seen = next;
                        Handler h = handler;
                        if (h != null && !destroyed) {
                            h.removeCallbacks(refresh);
                            h.post(refresh);
                        }
                    }
                } catch (Native.Failure f) {
                    android.os.SystemClock.sleep(STARTING_MS);
                }
            }
        }, "git-mirror-watch");
        watcher.setDaemon(true);
        watcher.start();
    }

    private static synchronized void holdAwake(Context context, long ms) {
        try {
            if (wakeLock == null) {
                PowerManager pm = (PowerManager) context.getApplicationContext().getSystemService(Context.POWER_SERVICE);
                wakeLock = pm.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "git-mirror:check");
                wakeLock.setReferenceCounted(false);
            }
            wakeLock.acquire(ms); // lets go by itself after ms, so a crash can never leave the phone awake
        } catch (RuntimeException ignored) {
            // no wake lock is better than no service
        }
    }

    private static synchronized void letSleep() {
        try {
            if (wakeLock != null && wakeLock.isHeld()) {
                wakeLock.release();
            }
        } catch (RuntimeException ignored) {
        }
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        String action = intent == null ? null : intent.getAction();
        if (ACTION_STOP.equals(action)) {
            // "Shutdown" in the notification: the same kill switch as in the app
            stopRefreshing();
            stopForeground(STOP_FOREGROUND_REMOVE);
            GitMirrorApp.quit(this, null);
            return START_NOT_STICKY;
        }

        running = true;
        setWanted(this, true);
        manager = (NotificationManager) getSystemService(Context.NOTIFICATION_SERVICE);
        manager.createNotificationChannel(
                new NotificationChannel(CHANNEL_ID, "Mirroring", NotificationManager.IMPORTANCE_LOW));

        manager.createNotificationChannel(
                new NotificationChannel(FAILURE_CHANNEL_ID, "Failures and connection requests", NotificationManager.IMPORTANCE_DEFAULT));

        manager.createNotificationChannel(
                new NotificationChannel(UPDATE_CHANNEL_ID, "App updates", NotificationManager.IMPORTANCE_DEFAULT));

        int immutable = PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT;
        openIntent = PendingIntent.getActivity(this, 0, new Intent(this, MainActivity.class), immutable);
        stopIntent = PendingIntent.getService(
                this, 1, new Intent(this, MirrorService.class).setAction(ACTION_STOP), immutable);
        checkIntent = PendingIntent.getService(
                this, 2, new Intent(this, MirrorService.class).setAction(ACTION_CHECK), immutable);
        keepIntent = PendingIntent.getService(
                this, 4, new Intent(this, MirrorService.class).setAction(ACTION_KEEP), immutable);
        alarmIntent = PendingIntent.getBroadcast(
                this, 3, new Intent(this, AlarmReceiver.class).setAction(ACTION_ALARM), immutable);

        // Must be on screen within seconds of startForegroundService, so it goes up before any asking. When the
        // service is already running it carries what is shown now, not a "Starting…" that would flash by.
        Notification notification = shownTitle != null
                ? build(shownTitle, shownText, shownProgress, shownBusy, shownClosing)
                : build("Git Mirror is running", "Starting…", -1, false, false);
        if (Build.VERSION.SDK_INT >= 34) {
            startForeground(NOTIFICATION_ID, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE);
        } else {
            startForeground(NOTIFICATION_ID, notification);
        }
        if (!foreground) {
            shownTitle = "Git Mirror is running";
            shownText = "Starting…";
            shownProgress = -1;
            shownBusy = false;
        }
        foreground = true;

        if (thread == null) {
            thread = new HandlerThread("git-mirror-notification");
            thread.start();
            handler = new Handler(thread.getLooper());
        }
        // A restart by the alarm starts no check here: the alarm already told the engine to look at the clock, and only
        // the engine knows whether a check is due and whether a connected device is doing it
        if (ACTION_CHECK.equals(action)) {
            handler.post(this::checkFromNotification);
        } else if (ACTION_KEEP.equals(action)) {
            handler.post(this::keepRunning);
        }
        handler.removeCallbacks(refresh);
        handler.post(refresh);
        // If Android ends the process, start the service again; the engine starts with the process
        return START_STICKY;
    }

    /** "Check now" in the notification: every enabled mirror, as with the button in the app. */
    private void checkFromNotification() {
        if (!GitMirrorApp.engineStarted() || GitMirrorApp.startError != null) {
            toast("Git Mirror is still starting. Try again in a moment.");
            return;
        }
        try {
            JSONObject r = Native.requestObject("check_now", Native.args("force", false, "limited", true));
            if (r.optBoolean("metered")) {
                toast("Not checking: this connection is metered. Open Git Mirror to check anyway.");
            } else if (r.optBoolean("battery_saver")) {
                toast("Not checking: battery saver is on. Open Git Mirror to check anyway.");
            } else {
                holdAwake(this, BUSY_WAKE_MS);
                if (handler != null) {
                    handler.removeCallbacks(refresh);
                    handler.postDelayed(refresh, 500);
                }
            }
        } catch (Native.Failure f) {
            toast(f.getMessage());
        }
    }

    /** "Keep running" in the notification while "Quit after the next check" counts down. */
    private void keepRunning() {
        if (!GitMirrorApp.engineStarted() || GitMirrorApp.startError != null) {
            return;
        }
        try {
            Native.request("cancel_self_quit");
            toast("Staying open. “Quit after the next check” is off again.");
        } catch (Native.Failure f) {
            toast(f.getMessage());
        }
        if (handler != null) {
            handler.removeCallbacks(refresh);
            handler.postDelayed(refresh, 300);
        }
    }

    private void toast(String text) {
        new Handler(Looper.getMainLooper()).post(() -> Toast.makeText(getApplicationContext(), text, Toast.LENGTH_LONG).show());
    }

    /** Asks the engine what it is doing and updates the notification. Runs on its own thread, never the main one. */
    private final Runnable refresh = new Runnable() {
        @Override
        public void run() {
            if (destroyed) {
                return;
            }
            long next = BUSY_DARK_MS;
            try {
                next = update();
            } catch (Throwable ignored) {
                // A failed refresh must never take the service (and with it the mirroring) down
            }
            if (!destroyed && handler != null) {
                handler.postDelayed(this, next);
            }
        }
    };

    /** Returns how long to wait before the next refresh. */
    private long update() {
        if (!foreground || GitMirrorApp.isQuitting()) {
            return IDLE_MS;
        }
        if (!GitMirrorApp.engineStarted()) {
            return STARTING_MS; // nothing to ask yet
        }
        if (GitMirrorApp.startError != null) {
            return IDLE_MS;
        }
        watchForChanges();
        JSONObject s;
        try {
            s = Native.requestObject("state");
        } catch (Native.Failure e) {
            return BUSY_DARK_MS;
        }

        showFailure(s.optJSONObject("failure"));
        showUpdate(s.optJSONObject("update"));

        // "Quit after the next check": when the countdown has run out, shut down the same way the button does
        if (GitMirrorApp.quitIfDue(this, null, s)) {
            return IDLE_MS;
        }
        JSONObject quit = s.optJSONObject("self_quit");
        boolean closing = quit != null && !quit.isNull("seconds_left");

        boolean busy = s.optBoolean("busy");
        String title;
        String text;
        int percent = -1; // -1: no bar; 0..100: a bar; 101: a bar of unknown length

        if (busy) {
            String current = optString(s, "current");
            title = current != null ? "Mirroring " + current : "Checking your mirrors";
            JSONObject progress = s.optJSONObject("progress");
            String detail = null;
            if (progress != null) {
                detail = optString(progress, "label");
                if (progress.isNull("frac")) {
                    percent = 101;
                } else {
                    percent = Math.max(0, Math.min(100, (int) Math.round(progress.optDouble("frac") * 100)));
                }
            } else {
                percent = 101;
            }
            if (detail == null) {
                detail = statusOf(s, current);
            }
            text = detail != null ? detail : "Working…";
        } else if (s.optBoolean("creating")) {
            title = "Git Mirror";
            text = "Creating a repo…";
        } else if (closing) {
            title = "Git Mirror is closing";
            text = "Shutting down in " + quit.optLong("seconds_left") + " s, as you asked. Tap Keep running to cancel.";
        } else {
            title = "Git Mirror is running";
            String nextCheck = optString(s, "next_check");
            text = nextCheck != null ? "Idle. Next check at " + nextCheck : "Idle. Waiting for a check";
        }

        // Awake while a check runs (a check that stalls when the screen turns off is the most common "it didn't
        // check" report); asleep again as soon as it is over
        if (busy) {
            holdAwake(this, BUSY_WAKE_MS);
            awakeForCheck = true;
        } else if (closing) {
            // A sleeping phone would not count the seconds down; stay awake just for them
            holdAwake(this, (quit.optLong("seconds_left") + 5) * 1000);
        } else if (awakeForCheck) {
            awakeForCheck = false;
            letSleep(); // the short hold after an alarm is left to run out on its own
        }
        long now = System.currentTimeMillis();
        if (!busy) {
            scheduleAlarm(s.optLong("next_check_ms", 0));
        } else if (alarmAt < now + WATCHDOG_MS / 3) {
            scheduleAlarm(now + WATCHDOG_MS); // moved ahead now and then, so it rarely fires while all is well
        }

        if (!title.equals(shownTitle) || !text.equals(shownText) || percent != shownProgress || busy != shownBusy
                || closing != shownClosing) {
            shownTitle = title;
            shownText = text;
            shownProgress = percent;
            shownBusy = busy;
            shownClosing = closing;
            manager.notify(NOTIFICATION_ID, build(title, text, percent, busy, closing));
        }
        return closing ? CLOSING_MS : busy ? (screenOn() ? BUSY_MS : BUSY_DARK_MS) : IDLE_MS;
    }

    private boolean screenOn() {
        PowerManager pm = (PowerManager) getSystemService(Context.POWER_SERVICE);
        return pm == null || pm.isInteractive();
    }

    /** One notification for what failed in the last check; it stays until swiped away. */
    private void showFailure(JSONObject failure) {
        if (failure == null || failure.optLong("id") == lastFailure) {
            return;
        }
        lastFailure = failure.optLong("id");
        String text = failure.optString("text");
        manager.notify(FAILURE_ID, new NotificationCompat.Builder(this, FAILURE_CHANNEL_ID)
                .setSmallIcon(R.drawable.ic_stat_mirror)
                .setContentTitle(failure.optString("title"))
                .setContentText(text)
                .setStyle(new NotificationCompat.BigTextStyle().bigText(text))
                .setContentIntent(openIntent)
                .setAutoCancel(true)
                .build());
    }

    /** False when Android would drop the notification about a new version. */
    static boolean canAnnounceUpdates(Context context) {
        if (!androidx.core.app.NotificationManagerCompat.from(context).areNotificationsEnabled()) {
            return false;
        }
        NotificationManager nm = (NotificationManager) context.getSystemService(Context.NOTIFICATION_SERVICE);
        NotificationChannel channel = nm.getNotificationChannel(UPDATE_CHANNEL_ID);
        return channel == null || channel.getImportance() != NotificationManager.IMPORTANCE_NONE;
    }

    /**
     * Announces a newer version once, even across restarts. Tapping it opens the update in Settings. While Android
     * would drop the notification (not allowed yet, or turned off) it doesn't count as announced.
     */
    private void showUpdate(JSONObject update) {
        if (update == null) {
            return;
        }
        String version = update.optString("version");
        android.content.SharedPreferences prefs = getSharedPreferences("updates", Context.MODE_PRIVATE);
        if (version.isEmpty() || version.equals(prefs.getString("announced", "")) || !canAnnounceUpdates(this)) {
            return;
        }
        PendingIntent openUpdates = PendingIntent.getActivity(this, 5,
                new Intent(this, MainActivity.class).putExtra(MainActivity.EXTRA_UPDATES, true),
                PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT);
        manager.notify(UPDATE_ID, new NotificationCompat.Builder(this, UPDATE_CHANNEL_ID)
                .setSmallIcon(R.drawable.ic_stat_mirror)
                .setContentTitle("Git-Mirror " + version + " is available")
                .setContentText("Tap to see and install the update.")
                .setContentIntent(openUpdates)
                .setAutoCancel(true)
                .build());
        prefs.edit().putString("announced", version).apply();
    }

    /**
     * Wakes the phone when the next scheduled check is due. The engine only looks at the clock while the
     * processor runs, so without this a sleeping phone checks whenever it happens to wake up next.
     * The alarm is inexact (no special permission) but is allowed to fire in Doze.
     */
    private void scheduleAlarm(long at) {
        if (at <= 0 || at == alarmAt || alarmIntent == null) {
            return;
        }
        AlarmManager alarms = (AlarmManager) getSystemService(Context.ALARM_SERVICE);
        if (alarms == null) {
            return;
        }
        try {
            alarms.setAndAllowWhileIdle(AlarmManager.RTC_WAKEUP, at, alarmIntent);
            alarmAt = at;
        } catch (RuntimeException ignored) {
            // no alarm: the check still runs whenever the phone is awake
        }
    }

    private void cancelAlarm() {
        try {
            AlarmManager alarms = (AlarmManager) getSystemService(Context.ALARM_SERVICE);
            if (alarms != null && alarmIntent != null) {
                alarms.cancel(alarmIntent);
            }
        } catch (RuntimeException ignored) {
        }
        alarmAt = 0;
    }

    /** The status line of the mirror that is being checked ("Syncing release 2/5"), if there is one. */
    private static String statusOf(JSONObject s, String current) {
        JSONArray mirrors = s.optJSONArray("mirrors");
        if (mirrors == null) {
            return null;
        }
        for (int i = 0; i < mirrors.length(); i++) {
            JSONObject m = mirrors.optJSONObject(i);
            if (m != null && (m.optBoolean("running") || (current != null && current.equals(m.optString("dst"))))) {
                return optString(m, "status");
            }
        }
        return null;
    }

    private static String optString(JSONObject o, String key) {
        if (o.isNull(key)) {
            return null;
        }
        String v = o.optString(key, "");
        return v.isEmpty() ? null : v;
    }

    private Notification build(String title, String text, int percent, boolean busy, boolean closing) {
        NotificationCompat.Builder b = new NotificationCompat.Builder(this, CHANNEL_ID)
                .setSmallIcon(R.drawable.ic_stat_mirror)
                .setContentTitle(title)
                .setContentText(text)
                .setStyle(new NotificationCompat.BigTextStyle().bigText(text))
                .setContentIntent(openIntent)
                .setOngoing(true)
                .setOnlyAlertOnce(true);
        if (closing) {
            b.addAction(R.drawable.ic_close, "Keep running", keepIntent);
        } else if (!busy) {
            b.addAction(R.drawable.ic_sync, "Check now", checkIntent); // while a check runs it would do nothing
        }
        b.addAction(R.drawable.ic_power, "Shutdown", stopIntent);
        if (percent == 101) {
            b.setProgress(0, 0, true);
        } else if (percent >= 0) {
            b.setProgress(100, percent, false);
        }
        return b.build();
    }

    private void stopRefreshing() {
        destroyed = true;
        running = false;
        // The alarm stays unless the user shut the app down: it is what recovers a service Android ended
        if (!wanted(this)) {
            cancelAlarm();
        }
        letSleep();
        if (watcher != null) {
            watcher = null;
            wakeEngine(); // the watcher sees that the service has ended
        }
        if (handler != null) {
            handler.removeCallbacksAndMessages(null);
        }
        if (thread != null) {
            thread.quitSafely();
            thread = null;
            handler = null;
        }
    }

    @Override
    public void onDestroy() {
        stopRefreshing();
        super.onDestroy();
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }
}
