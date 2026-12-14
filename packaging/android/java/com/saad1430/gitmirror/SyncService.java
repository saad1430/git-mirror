package com.saad1430.gitmirror;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.Service;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.os.Build;
import android.os.IBinder;

/**
 * Keeps the mirror checker alive after the window closes.
 * <p>
 * dataSync is limited to six hours on Android 15 and cannot be started from boot, so from
 * Android 14 up this uses specialUse. Older releases start it as dataSync.
 */
public class SyncService extends Service {
    private static final String CHANNEL = "git-mirror-sync";
    private static final int NOTE_ID = 1;

    static {
        System.loadLibrary("git_mirror");
    }

    private native void nativeStart(String dataDir);

    @Override
    public void onCreate() {
        super.onCreate();
        startInForeground();
        nativeStart(getFilesDir().getAbsolutePath());
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        startInForeground();
        return START_STICKY;
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }

    private void startInForeground() {
        NotificationManager manager = (NotificationManager) getSystemService(NOTIFICATION_SERVICE);
        if (Build.VERSION.SDK_INT >= 26) {
            NotificationChannel channel = new NotificationChannel(
                    CHANNEL, "Mirror checks", NotificationManager.IMPORTANCE_LOW);
            channel.setDescription("Keeps scheduled mirror checks running");
            manager.createNotificationChannel(channel);
        }
        Notification.Builder builder = Build.VERSION.SDK_INT >= 26
                ? new Notification.Builder(this, CHANNEL)
                : new Notification.Builder(this);
        builder.setSmallIcon(android.R.drawable.stat_notify_sync)
                .setContentTitle("Git-Mirror")
                .setContentText("Checking mirrors in the background")
                .setOngoing(true);
        Notification notification = builder.build();
        if (Build.VERSION.SDK_INT >= 34) {
            startForeground(NOTE_ID, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE);
        } else if (Build.VERSION.SDK_INT >= 29) {
            startForeground(NOTE_ID, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC);
        } else {
            startForeground(NOTE_ID, notification);
        }
    }
}
