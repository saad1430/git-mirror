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
        // On the very first launch the engine waits until the user has said where to keep the files
        if (StorageLocation.setupDone(this)) {
            startEngine(this);
        }
    }

    private static boolean engineStarted;

    /** True once the engine has been started (successfully or not); until then there is nothing to talk to. */
    static synchronized boolean engineStarted() {
        return engineStarted;
    }

    /**
     * Starts the Rust engine once per process, in the folder the user chose (or the app's own folder).
     * Called from onCreate, or from the first-run screen once the folder question has been answered.
     */
    static synchronized void startEngine(Application app) {
        if (engineStarted) {
            return;
        }
        engineStarted = true;
        try {
            // The default folder is the one the previous versions used, so mirrors and history carry over
            File data = StorageLocation.resolve(app);
            String err = Native.init(app, data.getAbsolutePath(), StorageLocation.privateDir(app).getAbsolutePath());
            startError = err == null || err.isEmpty() ? null : err;
        } catch (Throwable t) {
            startError = String.valueOf(t.getMessage());
        }
        if (startError == null) {
            try {
                // How other devices list this one (see DevicesPage)
                String name = android.provider.Settings.Global.getString(app.getContentResolver(), "device_name");
                Native.request("lan_name", Native.args("name", name == null || name.isEmpty() ? android.os.Build.MODEL : name));
            } catch (Native.Failure | RuntimeException ignored) {
                // it goes by a general name instead
            }
            try {
                JSONObject settings = Native.requestObject("settings");
                amoled = settings.optBoolean("amoled");
                remember(settings);
                applyTheme(settings.optString("theme", "system"));
            } catch (Native.Failure ignored) {
            }
        }
    }

    /** What swiping a mirror card does (ids as in SwipeAction); read by the mirror list on every touch. */
    static volatile String swipeRight = "check";
    static volatile String swipeLeft = "toggle";

    /** Keeps the settings that screens read without asking the engine each time. */
    static void remember(JSONObject settings) {
        swipeRight = settings.optString("swipe_right", "check");
        swipeLeft = settings.optString("swipe_left", "toggle");
    }

    /**
     * "Quit after the next check": once its countdown has run out the app shuts down with no question, the same way
     * the Shutdown button does. Returns true when that has started.
     */
    static boolean quitIfDue(Context context, Activity activity, JSONObject state) {
        JSONObject q = state == null ? null : state.optJSONObject("self_quit");
        if (q != null && q.optBoolean("due") && !quitting) {
            quit(context, activity);
            return true;
        }
        return false;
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
        MirrorService.setWanted(app, false);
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
                    nm.cancel(1); // the running notification; a failure notice stays to be read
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
