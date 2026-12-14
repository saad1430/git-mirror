package com.saad1430.gitmirror;

import android.Manifest;
import android.app.NativeActivity;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.os.Build;
import android.os.Bundle;

/**
 * NativeActivity's onCreate calls into Rust and does not return until the window closes,
 * so the background checker has to be started before that call.
 */
public class MirrorActivity extends NativeActivity {
    @Override
    protected void onCreate(Bundle savedInstanceState) {
        try {
            if (Build.VERSION.SDK_INT >= 33
                    && checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED) {
                requestPermissions(new String[]{Manifest.permission.POST_NOTIFICATIONS}, 1);
            }
        } catch (RuntimeException ignored) {
        }
        try {
            Intent service = new Intent(this, SyncService.class);
            if (Build.VERSION.SDK_INT >= 26) {
                startForegroundService(service);
            } else {
                startService(service);
            }
        } catch (RuntimeException ignored) {
        }
        super.onCreate(savedInstanceState);
    }
}
