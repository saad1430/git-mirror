package com.saad1430.gitmirror;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;

/** After a reboot or an app update: mirroring carries on, unless the user had pressed Shutdown. */
public class BootReceiver extends BroadcastReceiver {
    @Override
    public void onReceive(Context context, Intent intent) {
        String action = intent.getAction();
        if ((Intent.ACTION_BOOT_COMPLETED.equals(action) || Intent.ACTION_MY_PACKAGE_REPLACED.equals(action))
                && MirrorService.wanted(context) && StorageLocation.setupDone(context)) {
            MirrorService.revive(context, null);
        }
    }
}
