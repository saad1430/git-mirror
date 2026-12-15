package com.saad1430.gitmirror;

import android.view.LayoutInflater;
import android.view.Menu;
import android.view.View;
import android.view.ViewGroup;
import android.widget.TextView;

import androidx.annotation.NonNull;
import androidx.appcompat.widget.PopupMenu;
import androidx.recyclerview.widget.RecyclerView;

import com.google.android.material.button.MaterialButton;
import com.google.android.material.checkbox.MaterialCheckBox;
import com.google.android.material.chip.Chip;
import com.google.android.material.color.MaterialColors;
import com.google.android.material.dialog.MaterialAlertDialogBuilder;
import com.google.android.material.materialswitch.MaterialSwitch;
import com.google.android.material.progressindicator.CircularProgressIndicator;

import org.json.JSONArray;
import org.json.JSONObject;

import java.util.ArrayList;
import java.util.List;

/** One card per mirror: on/off switch, status, "Check now", and a menu for the rest. */
final class MirrorAdapter extends RecyclerView.Adapter<MirrorAdapter.Holder> {
    private final MainActivity activity;
    private final List<JSONObject> items = new ArrayList<>();

    MirrorAdapter(MainActivity activity) {
        this.activity = activity;
        setHasStableIds(true);
    }

    void set(JSONArray mirrors) {
        items.clear();
        for (int i = 0; i < mirrors.length(); i++) {
            JSONObject m = mirrors.optJSONObject(i);
            if (m != null) {
                items.add(m);
            }
        }
        notifyDataSetChanged();
    }

    @Override
    public long getItemId(int position) {
        return items.get(position).optString("dst").toLowerCase().hashCode();
    }

    @Override
    public int getItemCount() {
        return items.size();
    }

    @NonNull
    @Override
    public Holder onCreateViewHolder(@NonNull ViewGroup parent, int viewType) {
        return new Holder(LayoutInflater.from(parent.getContext()).inflate(R.layout.item_mirror, parent, false));
    }

    @Override
    public void onBindViewHolder(@NonNull Holder h, int position) {
        JSONObject m = items.get(position);
        String dst = m.optString("dst");
        boolean enabled = m.optBoolean("enabled");
        boolean running = m.optBoolean("running");

        h.dst.setText(dst);
        h.src.setText("from " + m.optString("src"));
        h.status.setText(m.optString("status"));
        int color = m.optBoolean("failed")
                ? MaterialColors.getColor(h.status, androidx.appcompat.R.attr.colorError)
                : MaterialColors.getColor(h.status, com.google.android.material.R.attr.colorOnSurfaceVariant);
        h.status.setTextColor(color);
        h.running.setVisibility(running ? View.VISIBLE : View.GONE);
        h.issues.setVisibility(m.optBoolean("issues") ? View.VISIBLE : View.GONE);
        h.itemView.setAlpha(enabled ? 1f : 0.6f);

        h.enabled.setOnCheckedChangeListener(null);
        h.enabled.setChecked(enabled);
        h.enabled.setOnCheckedChangeListener((b, on) -> activity.background(
                () -> Native.request("set_enabled", Native.args("dst", dst, "on", on)),
                v -> {
                    activity.message(on ? dst + " is on again." : dst + " is paused. It won't be checked until you turn it back on.");
                    activity.refresh();
                }));

        h.check.setEnabled(enabled && !running);
        h.check.setText(running ? "Checking…" : "Check now");
        h.check.setOnClickListener(v -> activity.checkNow(dst));
        h.more.setOnClickListener(v -> showMenu(v, m, position));
        h.itemView.setOnClickListener(v -> activity.openUrl(m.optString("dst_url")));
    }

    private void showMenu(View anchor, JSONObject m, int position) {
        String dst = m.optString("dst");
        PopupMenu popup = new PopupMenu(activity, anchor);
        popup.inflate(R.menu.mirror_item);
        Menu menu = popup.getMenu();
        menu.findItem(R.id.mirror_issues).setChecked(m.optBoolean("issues"));
        menu.findItem(R.id.mirror_up).setVisible(position > 0);
        menu.findItem(R.id.mirror_down).setVisible(position < items.size() - 1);
        popup.setOnMenuItemClickListener(item -> {
            int id = item.getItemId();
            if (id == R.id.mirror_open_dst) {
                activity.openUrl(m.optString("dst_url"));
            } else if (id == R.id.mirror_open_src) {
                activity.openUrl(m.optString("src_url"));
            } else if (id == R.id.mirror_issues) {
                boolean on = !m.optBoolean("issues");
                activity.background(() -> Native.request("set_issues", Native.args("dst", dst, "on", on)),
                        v -> activity.refresh());
            } else if (id == R.id.mirror_up || id == R.id.mirror_down) {
                int delta = id == R.id.mirror_up ? -1 : 1;
                activity.background(() -> Native.request("move", Native.args("dst", dst, "delta", delta)),
                        v -> activity.refresh());
            } else if (id == R.id.mirror_remove) {
                confirmRemove(dst);
            } else {
                return false;
            }
            return true;
        });
        popup.show();
    }

    private void confirmRemove(String dst) {
        View view = LayoutInflater.from(activity).inflate(R.layout.dialog_remove, null);
        ((TextView) view.findViewById(R.id.remove_message)).setText(
                "Git Mirror stops copying into " + dst + ". Nothing is deleted on GitHub.");
        MaterialCheckBox forget = view.findViewById(R.id.remove_forget);
        new MaterialAlertDialogBuilder(activity)
                .setTitle("Remove this mirror?")
                .setView(view)
                .setPositiveButton("Remove", (d, w) -> activity.background(
                        () -> Native.request("remove", Native.args("dst", dst, "forget", forget.isChecked())),
                        v -> {
                            activity.message("Removed " + dst + ".");
                            activity.refresh();
                        }))
                .setNegativeButton("Cancel", null)
                .show();
    }

    static final class Holder extends RecyclerView.ViewHolder {
        final TextView dst;
        final TextView src;
        final TextView status;
        final MaterialSwitch enabled;
        final CircularProgressIndicator running;
        final Chip issues;
        final MaterialButton check;
        final MaterialButton more;

        Holder(View v) {
            super(v);
            dst = v.findViewById(R.id.mirror_dst);
            src = v.findViewById(R.id.mirror_src);
            status = v.findViewById(R.id.mirror_status);
            enabled = v.findViewById(R.id.mirror_enabled);
            running = v.findViewById(R.id.mirror_running);
            issues = v.findViewById(R.id.mirror_issues_chip);
            check = v.findViewById(R.id.mirror_check);
            more = v.findViewById(R.id.mirror_more);
        }
    }
}
