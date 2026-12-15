package com.saad1430.gitmirror;

import android.app.Activity;
import android.app.Application;
import android.app.NotificationManager;
import android.content.Context;
import android.content.Intent;
import android.content.res.Configuration;
import android.os.Handler;
import android.os.Looper;
import android.os.Process;

import androidx.appcompat.app.AppCompatDelegate;

import com.google.android.material.color.DynamicColors;

import org.json.JSONObject;

import java.io.File;

/** Starts the Rust engine as soon as the process starts, whether the screen or the service came first. */
public class GitMirrorApp extends Application {
    /** Why the engine could not start, or null when it is running. */
    static String startError;

    private static volatile boolean quitting;

    @Override
    public void onCreate() {
        super.onCreate();
        DynamicColors.applyToActivitiesIfAvailable(this);
        try {
            // Same folder the previous (egui) version used, so mirrors and history carry over
            String err = Native.init(this, new File(getFilesDir(), "Git-Mirror").getAbsolutePath());
            startError = err == null || err.isEmpty() ? null : err;
        } catch (Throwable t) {
            startError = String.valueOf(t.getMessage());
        }
        if (startError == null) {
            try {
                JSONObject settings = Native.requestObject("settings");
                amoled = settings.optBoolean("amoled");
                applyTheme(settings.optString("theme", "system"));
            } catch (Native.Failure ignored) {
            }
        }
    }

    /** "Pure black (AMOLED)": applied by each screen when the dark theme is showing. */
    static volatile boolean amoled;

    /** Lays the pure-black overlay over a screen's theme. Call before the screen's super.onCreate. */
    static void applyAmoled(Activity activity) {
        if (!amoled) {
            return;
        }
        int mode = AppCompatDelegate.getDefaultNightMode();
        boolean systemDark = (activity.getApplicationContext().getResources().getConfiguration().uiMode
                & Configuration.UI_MODE_NIGHT_MASK) == Configuration.UI_MODE_NIGHT_YES;
        boolean dark = mode == AppCompatDelegate.MODE_NIGHT_YES || (mode != AppCompatDelegate.MODE_NIGHT_NO && systemDark);
        if (dark) {
            activity.getTheme().applyStyle(R.style.ThemeOverlay_GitMirror_Amoled, true);
        }
    }

    static void applyTheme(String theme) {
        int mode;
        switch (theme) {
            case "light":
                mode = AppCompatDelegate.MODE_NIGHT_NO;
                break;
            case "dark":
                mode = AppCompatDelegate.MODE_NIGHT_YES;
                break;
            default:
                mode = AppCompatDelegate.MODE_NIGHT_FOLLOW_SYSTEM;
        }
        if (AppCompatDelegate.getDefaultNightMode() != mode) {
            AppCompatDelegate.setDefaultNightMode(mode);
        }
    }

    /**
     * The kill switch: stops the running check (giving it a few seconds to finish the file it is on),
     * ends the background service, clears the notification, closes the screen and ends the process.
     * Nothing runs again until the user opens Git Mirror.
     */
    static void quit(Context context, Activity activity) {
        if (quitting) {
            return;
        }
        quitting = true;
        Context app = context.getApplicationContext();
        Handler main = new Handler(Looper.getMainLooper());
        new Thread(() -> {
            if (startError == null) {
                try {
                    Native.request("shutdown");
                } catch (Native.Failure ignored) {
                }
            }
            main.post(() -> {
                app.stopService(new Intent(app, MirrorService.class));
                NotificationManager nm = (NotificationManager) app.getSystemService(Context.NOTIFICATION_SERVICE);
                if (nm != null) {
                    nm.cancelAll();
                }
                if (activity != null) {
                    activity.finishAndRemoveTask();
                }
                // Let the screen close before the process goes away
                main.postDelayed(() -> Process.killProcess(Process.myPid()), 300);
            });
        }, "git-mirror-quit").start();
    }

    static boolean isQuitting() {
        return quitting;
    }
}
