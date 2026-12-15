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
import android.os.IBinder;
import android.os.Process;

import androidx.core.app.NotificationCompat;
import androidx.core.content.ContextCompat;

/**
 * Does no work itself. While it runs, Android keeps the app's process alive, so the mirroring
 * engine (a thread inside the Rust library) can keep checking on schedule with the screen off.
 */
public class MirrorService extends Service {
    private static final String CHANNEL_ID = "mirroring";
    private static final String ACTION_STOP = "com.saad1430.gitmirror.STOP";

    public static void start(Context context) {
        ContextCompat.startForegroundService(context, new Intent(context, MirrorService.class));
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        if (intent != null && ACTION_STOP.equals(intent.getAction())) {
            // "Stop" in the notification: shut everything down, including the engine
            stopForeground(true);
            stopSelf();
            Process.killProcess(Process.myPid());
            return START_NOT_STICKY;
        }

        NotificationManager manager = (NotificationManager) getSystemService(Context.NOTIFICATION_SERVICE);
        manager.createNotificationChannel(
                new NotificationChannel(CHANNEL_ID, "Mirroring", NotificationManager.IMPORTANCE_LOW));

        int immutable = PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT;
        PendingIntent open = PendingIntent.getActivity(this, 0, new Intent(this, MainActivity.class), immutable);
        PendingIntent stop = PendingIntent.getService(
                this, 1, new Intent(this, MirrorService.class).setAction(ACTION_STOP), immutable);

        Notification notification = new NotificationCompat.Builder(this, CHANNEL_ID)
                .setSmallIcon(R.drawable.ic_stat_mirror)
                .setContentTitle("Git-Mirror is running")
                .setContentText("Checking your mirrors on schedule")
                .setContentIntent(open)
                .setOngoing(true)
                .setOnlyAlertOnce(true)
                .addAction(0, "Stop", stop)
                .build();

        if (Build.VERSION.SDK_INT >= 34) {
            startForeground(1, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE);
        } else {
            startForeground(1, notification);
        }
        // If Android ever kills the process, don't bring back a notification without an engine behind it
        return START_NOT_STICKY;
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }
}
