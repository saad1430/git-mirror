package com.saad1430.gitmirror;

import android.content.Context;
import android.content.SharedPreferences;
import android.view.LayoutInflater;
import android.view.View;
import android.view.ViewGroup;
import android.widget.TextView;

import androidx.annotation.NonNull;
import androidx.recyclerview.widget.LinearLayoutManager;
import androidx.recyclerview.widget.RecyclerView;

import com.google.android.material.checkbox.MaterialCheckBox;

import org.json.JSONArray;
import org.json.JSONObject;

import java.util.ArrayList;
import java.util.List;

/** The live activity log, fetched a piece at a time from where the last fetch ended. */
final class ActivityPage {
    private static final int MAX_LINES = 3000;

    final View root;
    private final MainActivity activity;
    private final RecyclerView list;
    private final View empty;
    private final TextView count;
    private final SharedPreferences prefs;
    private final List<String> lines = new ArrayList<>();
    private final Adapter adapter = new Adapter();
    private boolean autoScroll;
    private long next;
    private boolean fetching;

    ActivityPage(MainActivity activity, View root) {
        this.activity = activity;
        this.root = root;
        list = root.findViewById(R.id.log_list);
        empty = root.findViewById(R.id.log_empty);
        count = root.findViewById(R.id.log_count);
        LinearLayoutManager layout = new LinearLayoutManager(activity);
        layout.setStackFromEnd(true);
        list.setLayoutManager(layout);
        list.setAdapter(adapter);

        prefs = activity.getSharedPreferences("ui", Context.MODE_PRIVATE);
        autoScroll = prefs.getBoolean("auto_scroll", true);
        MaterialCheckBox box = root.findViewById(R.id.log_auto_scroll);
        box.setChecked(autoScroll);
        box.setOnCheckedChangeListener((b, on) -> {
            autoScroll = on;
            prefs.edit().putBoolean("auto_scroll", on).apply();
            if (on) {
                scrollToEnd();
            }
        });
        root.findViewById(R.id.log_share).setOnClickListener(v -> share());
    }

    void update(JSONObject state) {
        empty.setVisibility(lines.isEmpty() ? View.VISIBLE : View.GONE);
        if (fetching || (state != null && state.optLong("log_end") == next)) {
            return;
        }
        fetching = true;
        long from = next;
        activity.background(() -> Native.requestObject("log", Native.args("from", from)), r -> {
            fetching = false;
            append(r);
        }, err -> fetching = false);
    }

    private void append(JSONObject r) {
        JSONArray add = r.optJSONArray("lines");
        next = r.optLong("next", next);
        if (add != null && add.length() > 0) {
            for (int i = 0; i < add.length(); i++) {
                lines.add(add.optString(i));
            }
            int over = lines.size() - MAX_LINES;
            if (over > 0) {
                lines.subList(0, over).clear();
            }
            adapter.notifyDataSetChanged();
            if (autoScroll) {
                scrollToEnd();
            }
        }
        showCount();
    }

    private void scrollToEnd() {
        if (!lines.isEmpty()) {
            list.scrollToPosition(lines.size() - 1);
        }
    }

    private void showCount() {
        empty.setVisibility(lines.isEmpty() ? View.VISIBLE : View.GONE);
        count.setText(lines.size() == 1 ? "1 line" : lines.size() + " lines");
    }

    void share() {
        if (lines.isEmpty()) {
            activity.message("The log is empty.");
            return;
        }
        activity.share("Git-Mirror activity", String.join("\n", lines));
    }

    void clear() {
        activity.background(() -> Native.request("clear_log"), v -> {
            lines.clear();
            adapter.notifyDataSetChanged();
            showCount();
        });
    }

    private final class Adapter extends RecyclerView.Adapter<RecyclerView.ViewHolder> {
        @NonNull
        @Override
        public RecyclerView.ViewHolder onCreateViewHolder(@NonNull ViewGroup parent, int viewType) {
            View v = LayoutInflater.from(parent.getContext()).inflate(R.layout.item_log_line, parent, false);
            return new RecyclerView.ViewHolder(v) {};
        }

        @Override
        public void onBindViewHolder(@NonNull RecyclerView.ViewHolder holder, int position) {
            ((TextView) holder.itemView).setText(lines.get(position));
        }

        @Override
        public int getItemCount() {
            return lines.size();
        }
    }
}
