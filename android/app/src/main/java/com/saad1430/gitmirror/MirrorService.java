package com.saad1430.gitmirror;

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

import androidx.core.app.NotificationCompat;
import androidx.core.content.ContextCompat;

import org.json.JSONArray;
import org.json.JSONObject;

/**
 * Does no mirroring itself. While it runs, Android keeps the app's process alive, so the mirroring
 * engine (a thread inside the Rust library) can keep checking on schedule with the screen off.
 * It also keeps its notification up to date with what the engine is doing right now.
 */
public class MirrorService extends Service {
    private static final String CHANNEL_ID = "mirroring";
    private static final String ACTION_STOP = "com.saad1430.gitmirror.STOP";
    private static final int NOTIFICATION_ID = 1;
    /** How often the notification is refreshed while a check is running, and while nothing is. */
    private static final long BUSY_MS = 2000;
    private static final long IDLE_MS = 10000;

    private NotificationManager manager;
    private PendingIntent openIntent;
    private PendingIntent stopIntent;
    private HandlerThread thread;
    private Handler handler;
    private boolean foreground;
    private volatile boolean destroyed;
    /** What the notification shows now, so it is only rebuilt when something changed. */
    private volatile String shownTitle;
    private volatile String shownText;
    private volatile int shownProgress = -2;

    public static void start(Context context) {
        ContextCompat.startForegroundService(context, new Intent(context, MirrorService.class));
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        if (intent != null && ACTION_STOP.equals(intent.getAction())) {
            // "Quit" in the notification: the same kill switch as in the app
            stopRefreshing();
            stopForeground(STOP_FOREGROUND_REMOVE);
            GitMirrorApp.quit(this, null);
            return START_NOT_STICKY;
        }

        manager = (NotificationManager) getSystemService(Context.NOTIFICATION_SERVICE);
        manager.createNotificationChannel(
                new NotificationChannel(CHANNEL_ID, "Mirroring", NotificationManager.IMPORTANCE_LOW));

        int immutable = PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT;
        openIntent = PendingIntent.getActivity(this, 0, new Intent(this, MainActivity.class), immutable);
        stopIntent = PendingIntent.getService(
                this, 1, new Intent(this, MirrorService.class).setAction(ACTION_STOP), immutable);

        // Must be on screen within seconds of startForegroundService, so it goes up before any asking
        Notification notification = build("Git Mirror is running", "Starting…", -1);
        if (Build.VERSION.SDK_INT >= 34) {
            startForeground(NOTIFICATION_ID, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE);
        } else {
            startForeground(NOTIFICATION_ID, notification);
        }
        foreground = true;
        shownTitle = "Git Mirror is running";
        shownText = "Starting…";
        shownProgress = -1;

        if (thread == null) {
            thread = new HandlerThread("git-mirror-notification");
            thread.start();
            handler = new Handler(thread.getLooper());
        }
        handler.removeCallbacks(refresh);
        handler.post(refresh);
        // If Android ever kills the process, don't bring back a notification without an engine behind it
        return START_NOT_STICKY;
    }

    /** Asks the engine what it is doing and updates the notification. Runs on its own thread, never the main one. */
    private final Runnable refresh = new Runnable() {
        @Override
        public void run() {
            if (destroyed) {
                return;
            }
            long next = IDLE_MS;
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
        if (!GitMirrorApp.engineStarted() || GitMirrorApp.startError != null) {
            return IDLE_MS; // nothing to ask yet
        }
        JSONObject s;
        try {
            s = Native.requestObject("state");
        } catch (Native.Failure e) {
            return IDLE_MS;
        }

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
        } else {
            title = "Git Mirror is running";
            String nextCheck = optString(s, "next_check");
            text = nextCheck != null ? "Idle. Next check at " + nextCheck : "Idle. Waiting for a check";
        }

        if (!title.equals(shownTitle) || !text.equals(shownText) || percent != shownProgress) {
            shownTitle = title;
            shownText = text;
            shownProgress = percent;
            manager.notify(NOTIFICATION_ID, build(title, text, percent));
        }
        return busy ? BUSY_MS : IDLE_MS;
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

    private Notification build(String title, String text, int percent) {
        NotificationCompat.Builder b = new NotificationCompat.Builder(this, CHANNEL_ID)
                .setSmallIcon(R.drawable.ic_stat_mirror)
                .setContentTitle(title)
                .setContentText(text)
                .setStyle(new NotificationCompat.BigTextStyle().bigText(text))
                .setContentIntent(openIntent)
                .setOngoing(true)
                .setOnlyAlertOnce(true)
                .addAction(R.drawable.ic_power, "Quit Git Mirror", stopIntent);
        if (percent == 101) {
            b.setProgress(0, 0, true);
        } else if (percent >= 0) {
            b.setProgress(100, percent, false);
        }
        return b.build();
    }

    private void stopRefreshing() {
        destroyed = true;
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
