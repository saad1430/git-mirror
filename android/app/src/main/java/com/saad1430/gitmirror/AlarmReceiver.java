package com.saad1430.gitmirror;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;

/**
 * Fired by the alarm {@link MirrorService} sets for the next scheduled check. Its whole job is to wake the phone
 * and keep it awake for a moment, and to tell the engine (which sleeps in between) to look at the clock, so that it
 * starts the check that is due.
 */
public class AlarmReceiver extends BroadcastReceiver {
    @Override
    public void onReceive(Context context, Intent intent) {
        MirrorService.onAlarm(context);
    }
}
