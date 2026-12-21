package com.saad1430.gitmirror;

import android.os.SystemClock;
import android.text.format.DateFormat;
import android.view.LayoutInflater;
import android.view.View;
import android.widget.LinearLayout;
import android.widget.TextView;

import com.google.android.material.dialog.MaterialAlertDialogBuilder;

import org.json.JSONArray;
import org.json.JSONObject;

import java.util.Date;

/** What Git Mirror has done: this session, all time, and per mirror. */
final class StatsPage {
    private static final long REFRESH_MS = 3000;

    final View root;
    private final MainActivity activity;
    private final LinearLayout session;
    private final LinearLayout all;
    private final LinearLayout mirrors;
    private long loadedAt;

    StatsPage(MainActivity activity, View root) {
        this.activity = activity;
        this.root = root;
        session = root.findViewById(R.id.stats_session);
        all = root.findViewById(R.id.stats_all);
        mirrors = root.findViewById(R.id.stats_mirrors);

        root.findViewById(R.id.stats_share).setOnClickListener(v -> activity.background(
                () -> (String) Native.request("stats_summary"),
                text -> activity.share("Git Mirror statistics", text)));
        root.findViewById(R.id.stats_reset).setOnClickListener(v -> new MaterialAlertDialogBuilder(activity)
                .setTitle("Reset statistics?")
                .setMessage("All counters go back to zero. Your mirrors and what was already copied are kept.")
                .setPositiveButton("Reset", (d, w) -> activity.background(() -> Native.request("reset_stats"), x -> load()))
                .setNegativeButton("Cancel", null)
                .show());
    }

    /** Called every second while the page is showing. */
    void tick() {
        if (SystemClock.elapsedRealtime() - loadedAt >= REFRESH_MS) {
            load();
        }
    }

    void load() {
        loadedAt = SystemClock.elapsedRealtime();
        activity.background(() -> Native.requestObject("stats"), this::show);
    }

    private void show(JSONObject s) {
        JSONObject now = s.optJSONObject("session");
        clear(session);
        if (now != null) {
            row(session, "Started at", when(now, "started_ms", null));
            row(session, "Actual time working", now.optString("working", "0 s"));
            row(session, "Checks", now.optString("runs"));
            row(session, "Releases copied", now.optString("releases"));
            row(session, "Files copied", now.optString("assets"));
            row(session, "Issues and PRs copied", now.optString("issues"));
            row(session, "Downloaded", now.optString("down"));
            row(session, "Uploaded", now.optString("up"));
            row(session, "Data used", now.optString("total"));
            row(session, "Errors", now.optString("errors"));
        }

        JSONObject t = s.optJSONObject("all");
        clear(all);
        if (t != null) {
            String since = when(t, "since_ms", "since");
            if (since != null) {
                row(all, "Counting since", since);
            }
            row(all, "Checks", t.optString("runs"));
            row(all, "Checks skipped (metered)", t.optString("skipped"));
            row(all, "Releases copied", t.optString("releases"));
            row(all, "Files copied", t.optString("assets"));
            row(all, "Issues and PRs copied", t.optString("issues"));
            row(all, "Downloaded", t.optString("down"));
            row(all, "Uploaded", t.optString("up"));
            row(all, "Data used", t.optString("total"));
            row(all, "Errors", t.optString("errors"));
        }
        JSONObject last = s.optJSONObject("last_run");
        if (last != null) {
            String started = when(last, "started_ms", "started");
            if (started != null) {
                row(all, "Last check", started);
            }
            // "took" is worked out by the engine in minutes, hours or days as fits, not as a bare number of seconds
            row(all, "It took", last.optString("took", last.optLong("seconds") + " s") + ", " + last.optString("used"));
        }

        JSONArray list = s.optJSONArray("mirrors");
        clear(mirrors);
        if (list == null || list.length() == 0) {
            row(mirrors, "No mirrors yet", "");
        } else {
            for (int i = 0; i < list.length(); i++) {
                JSONObject m = list.optJSONObject(i);
                if (m == null) {
                    continue;
                }
                String lastOk = when(m, "last_ok_ms", "last_ok");
                row(mirrors, m.optString("dst"), m.optLong("releases") + " releases");
                row(mirrors, "    ↓ " + m.optString("down") + "   ↑ " + m.optString("up"),
                        lastOk != null ? "last OK " + lastOk : "not copied yet");
            }
        }
    }

    /**
     * A time in the phone's own date and time format (its language, and its 12 or 24 hour clock setting).
     * The engine sends milliseconds since 1970; textKey is the plain text to fall back on, or null.
     */
    private String when(JSONObject o, String msKey, String textKey) {
        if (o.has(msKey) && !o.isNull(msKey)) {
            Date date = new Date(o.optLong(msKey));
            return DateFormat.getMediumDateFormat(activity).format(date) + " " + DateFormat.getTimeFormat(activity).format(date);
        }
        return textKey == null ? null : MainActivity.optString(o, textKey);
    }

    /** Removes the rows but keeps the section title (the first child). */
    private static void clear(LinearLayout section) {
        if (section.getChildCount() > 1) {
            section.removeViews(1, section.getChildCount() - 1);
        }
    }

    private void row(LinearLayout section, String label, String value) {
        View v = LayoutInflater.from(activity).inflate(R.layout.item_stat_row, section, false);
        ((TextView) v.findViewById(R.id.stat_label)).setText(label);
        ((TextView) v.findViewById(R.id.stat_value)).setText(value);
        section.addView(v);
    }
}
