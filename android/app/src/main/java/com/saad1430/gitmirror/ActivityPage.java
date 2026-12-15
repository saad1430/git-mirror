package com.saad1430.gitmirror;

import android.view.LayoutInflater;
import android.view.View;
import android.view.ViewGroup;
import android.widget.TextView;

import androidx.annotation.NonNull;
import androidx.recyclerview.widget.LinearLayoutManager;
import androidx.recyclerview.widget.RecyclerView;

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
    private final LinearLayoutManager layout;
    private final View empty;
    private final List<String> lines = new ArrayList<>();
    private final Adapter adapter = new Adapter();
    private long next;
    private boolean fetching;

    ActivityPage(MainActivity activity, View root) {
        this.activity = activity;
        this.root = root;
        list = root.findViewById(R.id.log_list);
        empty = root.findViewById(R.id.log_empty);
        layout = new LinearLayoutManager(activity);
        layout.setStackFromEnd(true);
        list.setLayoutManager(layout);
        list.setAdapter(adapter);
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
            boolean atBottom = !list.canScrollVertically(1);
            for (int i = 0; i < add.length(); i++) {
                lines.add(add.optString(i));
            }
            int over = lines.size() - MAX_LINES;
            if (over > 0) {
                lines.subList(0, over).clear();
            }
            adapter.notifyDataSetChanged();
            if (atBottom) {
                list.scrollToPosition(lines.size() - 1);
            }
        }
        empty.setVisibility(lines.isEmpty() ? View.VISIBLE : View.GONE);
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
            empty.setVisibility(View.VISIBLE);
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
