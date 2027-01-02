package com.saad1430.gitmirror;

import android.content.res.Configuration;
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
import java.util.Collections;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Set;

/**
 * One card per mirror: on/off switch, status, "Check now", and a menu for the rest. Tapping a card lists what can
 * be done with the mirror (open or copy either repo, delete it); pressing and holding it starts moving it (see
 * MirrorsPage). A mirror that is switched off is a short card in portrait. While picking several mirrors to
 * remove, a tap ticks or unticks a card instead.
 */
final class MirrorAdapter extends RecyclerView.Adapter<MirrorAdapter.Holder> {
    private final MainActivity activity;
    private final List<JSONObject> items = new ArrayList<>();
    private final Set<String> selected = new LinkedHashSet<>();
    private boolean selecting;
    /** The mirrors whose different destination was already asked about by itself; the button asks again. */
    private static final Set<String> askedAbout = new LinkedHashSet<>();
    /** The mirrors whose removal was already recommended; the button stays. */
    private static final Set<String> advised = new LinkedHashSet<>();

    MirrorAdapter(MainActivity activity) {
        this.activity = activity;
        setHasStableIds(true);
    }

    void set(JSONArray mirrors) {
        items.clear();
        Set<String> names = new LinkedHashSet<>();
        for (int i = 0; i < mirrors.length(); i++) {
            JSONObject m = mirrors.optJSONObject(i);
            if (m != null) {
                items.add(m);
                names.add(m.optString("dst"));
            }
        }
        // A mirror that is gone (removed elsewhere) can't stay ticked
        if (selected.retainAll(names)) {
            activity.selectionChanged();
        }
        notifyDataSetChanged();
        for (JSONObject m : items) {
            // Not on top of another question, and not while the app is in the background
            if (m.optBoolean("conflict") && !selecting && activity.canResolve() && activity.hasWindowFocus()
                    && !askedAbout.contains(m.optString("dst"))) {
                resolve(m);
                break;
            }
            // GitHub can't hold this repo: removing the mirror is recommended, once
            if (m.optBoolean("too_big") && !selecting && activity.hasWindowFocus() && advised.add(m.optString("dst"))) {
                confirmRemove(java.util.Collections.singletonList(m.optString("dst")), m.optString("status"));
                break;
            }
        }
    }

    // ---------- a destination with different code ----------

    /** The destination holds code the source doesn't have: asks what to do with it. */
    private void resolve(JSONObject m) {
        String dst = m.optString("dst");
        askedAbout.add(dst);
        if (!activity.canResolve()) {
            activity.message("Connect your GitHub account in Settings first.");
            return;
        }
        String[] labels = {"Copy into a new repo", "Delete what is there and replace it", "Turn this mirror off"};
        // A list and a message can't be shown together, so the title says it all
        new MaterialAlertDialogBuilder(activity)
                .setTitle(dst + " has code that is not in the source. What should happen?")
                .setItems(labels, (d, which) -> {
                    if (which == 0) {
                        newDestination(dst, m.optString("other_dst"));
                    } else if (which == 1) {
                        confirmReplace(dst, m.optString("src"));
                    } else {
                        activity.background(() -> Native.request("set_enabled", Native.args("dst", dst, "on", false)), v -> {
                            activity.message(dst + " is paused. It won't be checked until you turn it back on.");
                            activity.refresh();
                        });
                    }
                })
                .setNegativeButton("Decide later", null)
                .show();
    }

    private void confirmReplace(String dst, String src) {
        new MaterialAlertDialogBuilder(activity)
                .setTitle("Delete what is there?")
                .setMessage("This deletes all code, branches, tags and releases that are only in " + dst + ", and copies " + src
                        + " into it. Its issues, pull requests, stars and settings stay.\n\nThis can't be undone.")
                .setPositiveButton("Delete and replace", (d, w) -> activity.replaceDestination(dst, false))
                .setNegativeButton("Cancel", null)
                .show();
    }

    private void newDestination(String dst, String offered) {
        View view = LayoutInflater.from(activity).inflate(R.layout.dialog_new_destination, null);
        android.widget.EditText name = view.findViewById(R.id.new_dst_name);
        MaterialCheckBox hidden = view.findViewById(R.id.new_dst_private);
        name.setText(offered);
        ((TextView) view.findViewById(R.id.new_dst_hint)).setText("Git Mirror creates this repo and copies into it from now on. "
                + dst + " stays as it is.");
        androidx.appcompat.app.AlertDialog dialog = new MaterialAlertDialogBuilder(activity)
                .setTitle("Copy into a new repo")
                .setView(view)
                .setPositiveButton("Create", null)
                .setNegativeButton("Cancel", null)
                .show();
        dialog.getButton(androidx.appcompat.app.AlertDialog.BUTTON_POSITIVE).setOnClickListener(v -> {
            String to = MainActivity.text(name);
            boolean isPrivate = hidden.isChecked();
            activity.background(() -> Native.request("new_dst", Native.args("dst", dst, "new", to, "private", isPrivate)), x -> {
                dialog.dismiss();
                activity.message("Creating " + to + "…");
                activity.refresh();
            }, name::setError);
        });
    }

    // ---------- order ----------

    /** Moves a card while it is dragged; the new order is saved when it is dropped. */
    void move(int from, int to) {
        if (from < 0 || to < 0 || from >= items.size() || to >= items.size() || from == to) {
            return;
        }
        items.add(to, items.remove(from));
        notifyItemMoved(from, to);
    }

    /** The mirrors' destinations in the order shown. */
    List<String> order() {
        List<String> out = new ArrayList<>();
        for (JSONObject m : items) {
            out.add(m.optString("dst"));
        }
        return out;
    }

    // ---------- swiping ----------

    /** The mirror shown at this position, or null. The swipe background reads what to say from it. */
    JSONObject itemAt(int position) {
        return position >= 0 && position < items.size() ? items.get(position) : null;
    }

    /** A card was swiped: does what Settings says for that direction. The card itself springs back. */
    void swiped(int position, SwipeAction action) {
        JSONObject m = itemAt(position);
        if (m == null || action == SwipeAction.NONE) {
            return;
        }
        String dst = m.optString("dst");
        boolean enabled = m.optBoolean("enabled", true);
        switch (action) {
            case CHECK:
                if (!enabled) {
                    activity.message(dst + " is off. Turn it on first.");
                } else if (m.optBoolean("running")) {
                    activity.message(dst + " is being checked right now.");
                } else {
                    activity.checkNow(dst);
                }
                break;
            case TOGGLE:
                activity.background(
                        () -> Native.request("set_enabled", Native.args("dst", dst, "on", !enabled)),
                        v -> {
                            activity.message(!enabled ? dst + " is on again." : dst + " is paused. It won't be checked until you turn it back on.");
                            activity.refresh();
                        });
                break;
            case OPEN_SRC:
                activity.openUrl(m.optString("src_url"));
                break;
            case OPEN_DST:
                activity.openUrl(m.optString("dst_url"));
                break;
            case ISSUES: {
                boolean on = !m.optBoolean("issues");
                activity.background(() -> Native.request("set_issues", Native.args("dst", dst, "on", on)),
                        v -> activity.refresh());
                break;
            }
            case SELECT:
                startSelecting(dst);
                break;
            case REMOVE:
                confirmRemove(Collections.singletonList(dst));
                break;
            default:
        }
    }

    // ---------- picking several ----------

    boolean isSelecting() {
        return selecting;
    }

    int selectedCount() {
        return selected.size();
    }

    int count() {
        return items.size();
    }

    void startSelecting(String first) {
        selecting = true;
        selected.clear();
        if (first != null) {
            selected.add(first);
        }
        notifyDataSetChanged();
        activity.selectionChanged();
    }

    void stopSelecting() {
        if (!selecting) {
            return;
        }
        selecting = false;
        selected.clear();
        notifyDataSetChanged();
        activity.selectionChanged();
    }

    void selectAll() {
        if (selected.size() == items.size()) {
            selected.clear(); // a second tap lets go of everything
        } else {
            for (JSONObject m : items) {
                selected.add(m.optString("dst"));
            }
        }
        notifyDataSetChanged();
        activity.selectionChanged();
    }

    /** Ticks what is not ticked and unticks what is. */
    void invertSelection() {
        for (JSONObject m : items) {
            String dst = m.optString("dst");
            if (!selected.remove(dst)) {
                selected.add(dst);
            }
        }
        notifyDataSetChanged();
        activity.selectionChanged();
    }

    /** Pauses every ticked mirror that is on. The mirrors stay in the list and can be turned on again. */
    void disableSelected() {
        List<String> dsts = new ArrayList<>();
        for (JSONObject m : items) { // in list order
            String dst = m.optString("dst");
            if (selected.contains(dst) && m.optBoolean("enabled", true)) {
                dsts.add(dst);
            }
        }
        if (dsts.isEmpty()) {
            activity.message("The selected mirrors are already off.");
            return;
        }
        activity.background(() -> {
            for (String dst : dsts) {
                Native.request("set_enabled", Native.args("dst", dst, "on", false));
            }
            return dsts.size();
        }, n -> {
            activity.message(n == 1 ? "Turned off " + dsts.get(0) + "." : "Turned off " + n + " mirrors.");
            stopSelecting();
            activity.refresh();
        });
    }

    private void toggle(String dst, boolean on) {
        if (on) {
            selected.add(dst);
        } else {
            selected.remove(dst);
        }
        activity.selectionChanged();
    }

    /** Asks before removing every ticked mirror. */
    void removeSelected() {
        List<String> dsts = new ArrayList<>();
        for (JSONObject m : items) { // in list order
            if (selected.contains(m.optString("dst"))) {
                dsts.add(m.optString("dst"));
            }
        }
        if (!dsts.isEmpty()) {
            confirmRemove(dsts);
        }
    }

    // ---------- the adapter ----------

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

        // A switched-off mirror has nothing to check, so in portrait it is a short card. Landscape keeps the full one.
        boolean portrait = activity.getResources().getConfiguration().orientation == Configuration.ORIENTATION_PORTRAIT;
        boolean compact = !enabled && portrait;
        float d = h.itemView.getResources().getDisplayMetrics().density;
        h.body.setPadding(Math.round(16 * d), Math.round((compact ? 8 : 14) * d), Math.round(8 * d), Math.round(8 * d));
        h.details.setVisibility(compact ? View.GONE : View.VISIBLE);
        h.moreCompact.setVisibility(compact ? View.VISIBLE : View.GONE);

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

        h.select.setVisibility(selecting ? View.VISIBLE : View.GONE);
        h.select.setOnCheckedChangeListener(null);
        h.select.setChecked(selected.contains(dst));
        h.select.setOnCheckedChangeListener((b, on) -> toggle(dst, on));

        boolean tooBig = m.optBoolean("too_big");
        h.resolve.setVisibility((m.optBoolean("conflict") || tooBig) && !running ? View.VISIBLE : View.GONE);
        h.resolve.setText(tooBig ? "Remove" : "Resolve");
        h.resolve.setOnClickListener(v -> {
            if (tooBig) {
                confirmRemove(java.util.Collections.singletonList(dst), m.optString("status"));
            } else {
                resolve(m);
            }
        });
        h.check.setEnabled(enabled && !running);
        h.check.setText(running ? "Checking…" : "Check now");
        h.check.setOnClickListener(v -> activity.checkNow(dst));
        View.OnClickListener menu = v -> showMenu(v, m, h.getBindingAdapterPosition());
        h.more.setOnClickListener(menu);
        h.moreCompact.setOnClickListener(menu);
        h.itemView.setOnClickListener(v -> {
            if (selecting) {
                boolean on = !selected.contains(dst);
                toggle(dst, on);
                h.select.setOnCheckedChangeListener(null);
                h.select.setChecked(on);
                h.select.setOnCheckedChangeListener((b, now) -> toggle(dst, now));
            } else {
                showActions(m);
            }
        });
    }

    /** What a tap on a card offers. */
    private void showActions(JSONObject m) {
        String dst = m.optString("dst");
        String srcUrl = m.optString("src_url");
        String dstUrl = m.optString("dst_url");
        String[] labels = {
                "Open source repo",
                "Copy source repo link",
                "Open destination repo",
                "Copy destination repo link",
                "Change source",
                "Delete this mirror"
        };
        new MaterialAlertDialogBuilder(activity)
                .setTitle(dst)
                .setItems(labels, (dialog, which) -> {
                    switch (which) {
                        case 0:
                            activity.openUrl(srcUrl);
                            break;
                        case 1:
                            activity.copy("Source repo link", srcUrl);
                            activity.message("Source repo link copied.");
                            break;
                        case 2:
                            activity.openUrl(dstUrl);
                            break;
                        case 3:
                            activity.copy("Destination repo link", dstUrl);
                            activity.message("Destination repo link copied.");
                            break;
                        case 4:
                            changeSource(dst, m.optString("src"));
                            break;
                        default:
                            confirmRemove(Collections.singletonList(dst));
                    }
                })
                .show();
    }

    private void showMenu(View anchor, JSONObject m, int position) {
        String dst = m.optString("dst");
        PopupMenu popup = new PopupMenu(activity, anchor);
        popup.inflate(R.menu.mirror_item);
        Menu menu = popup.getMenu();
        boolean canCheck = m.optBoolean("enabled", true) && !m.optBoolean("running");
        menu.findItem(R.id.mirror_check_code).setEnabled(canCheck);
        menu.findItem(R.id.mirror_check_releases).setEnabled(canCheck);
        menu.findItem(R.id.mirror_issues).setChecked(m.optBoolean("issues"));
        menu.findItem(R.id.mirror_up).setVisible(position > 0);
        menu.findItem(R.id.mirror_down).setVisible(position >= 0 && position < items.size() - 1);
        menu.findItem(R.id.mirror_select).setVisible(items.size() > 1);
        popup.setOnMenuItemClickListener(item -> {
            int id = item.getItemId();
            if (id == R.id.mirror_open_dst) {
                activity.openUrl(m.optString("dst_url"));
            } else if (id == R.id.mirror_open_src) {
                activity.openUrl(m.optString("src_url"));
            } else if (id == R.id.mirror_check_code) {
                activity.checkOnly(dst, "code");
            } else if (id == R.id.mirror_check_releases) {
                activity.checkOnly(dst, "releases");
            } else if (id == R.id.mirror_source) {
                changeSource(dst, m.optString("src"));
            } else if (id == R.id.mirror_issues) {
                boolean on = !m.optBoolean("issues");
                activity.background(() -> Native.request("set_issues", Native.args("dst", dst, "on", on)),
                        v -> activity.refresh());
            } else if (id == R.id.mirror_up || id == R.id.mirror_down) {
                int delta = id == R.id.mirror_up ? -1 : 1;
                activity.background(() -> Native.request("move", Native.args("dst", dst, "delta", delta)),
                        v -> activity.refresh());
            } else if (id == R.id.mirror_select) {
                startSelecting(dst);
            } else if (id == R.id.mirror_remove) {
                confirmRemove(Collections.singletonList(dst));
            } else {
                return false;
            }
            return true;
        });
        popup.show();
    }

    /** Points a mirror at another repo or server, without removing it first. */
    private void changeSource(String dst, String current) {
        android.widget.EditText input = new android.widget.EditText(activity);
        input.setInputType(android.text.InputType.TYPE_CLASS_TEXT | android.text.InputType.TYPE_TEXT_VARIATION_URI);
        input.setText(current);
        int pad = Math.round(24 * activity.getResources().getDisplayMetrics().density);
        android.widget.FrameLayout box = new android.widget.FrameLayout(activity);
        box.setPadding(pad, 0, pad, 0);
        box.addView(input);
        androidx.appcompat.app.AlertDialog dialog = new MaterialAlertDialogBuilder(activity)
                .setTitle("Change source")
                .setMessage("Copy into " + dst + " from:")
                .setView(box)
                .setPositiveButton("Save", null)
                .setNegativeButton("Cancel", null)
                .show();
        dialog.getButton(androidx.appcompat.app.AlertDialog.BUTTON_POSITIVE).setOnClickListener(v -> {
            String src = MainActivity.text(input);
            activity.background(() -> Native.request("set_source", Native.args("dst", dst, "src", src)), x -> {
                dialog.dismiss();
                activity.message("Source changed. It is used from the next check.");
                activity.refresh();
            }, input::setError);
        });
    }

    /** Removing one mirror or several: the same question, worded for how many. */
    private void confirmRemove(List<String> dsts) {
        confirmRemove(dsts, null);
    }

    /** `reason`: why the app recommends it, or null when the user asked. */
    private void confirmRemove(List<String> dsts, String reason) {
        boolean many = dsts.size() > 1;
        View view = LayoutInflater.from(activity).inflate(R.layout.dialog_remove, null);
        String message;
        if (many) {
            StringBuilder sb = new StringBuilder("Git Mirror stops copying into:\n");
            for (int i = 0; i < dsts.size() && i < 8; i++) {
                sb.append("\n• ").append(dsts.get(i));
            }
            if (dsts.size() > 8) {
                sb.append("\n• and ").append(dsts.size() - 8).append(" more");
            }
            message = sb.append("\n\nNothing is deleted on GitHub.").toString();
        } else {
            message = "Git Mirror stops copying into " + dsts.get(0) + ". Nothing is deleted on GitHub.";
        }
        if (reason != null) {
            message = reason + "\n\n" + message;
        }
        ((TextView) view.findViewById(R.id.remove_message)).setText(message);
        MaterialCheckBox forget = view.findViewById(R.id.remove_forget);
        new MaterialAlertDialogBuilder(activity)
                .setTitle(many ? "Remove " + dsts.size() + " mirrors?" : "Remove this mirror?")
                .setView(view)
                .setPositiveButton("Remove", (d, w) -> {
                    boolean forgetHistory = forget.isChecked();
                    activity.background(
                            () -> many
                                    ? Native.request("remove_many", Native.args("dsts", new JSONArray(dsts), "forget", forgetHistory))
                                    : Native.request("remove", Native.args("dst", dsts.get(0), "forget", forgetHistory)),
                            v -> {
                                activity.message(many ? "Removed " + dsts.size() + " mirrors." : "Removed " + dsts.get(0) + ".");
                                stopSelecting();
                                activity.refresh();
                            });
                })
                .setNegativeButton("Cancel", null)
                .show();
    }

    static final class Holder extends RecyclerView.ViewHolder {
        final View body;
        final View details;
        final TextView dst;
        final TextView src;
        final TextView status;
        final MaterialSwitch enabled;
        final MaterialCheckBox select;
        final CircularProgressIndicator running;
        final Chip issues;
        final MaterialButton resolve;
        final MaterialButton check;
        final MaterialButton more;
        final MaterialButton moreCompact;

        Holder(View v) {
            super(v);
            body = v.findViewById(R.id.mirror_body);
            details = v.findViewById(R.id.mirror_details);
            dst = v.findViewById(R.id.mirror_dst);
            src = v.findViewById(R.id.mirror_src);
            status = v.findViewById(R.id.mirror_status);
            enabled = v.findViewById(R.id.mirror_enabled);
            select = v.findViewById(R.id.mirror_select);
            running = v.findViewById(R.id.mirror_running);
            issues = v.findViewById(R.id.mirror_issues_chip);
            resolve = v.findViewById(R.id.mirror_resolve);
            check = v.findViewById(R.id.mirror_check);
            more = v.findViewById(R.id.mirror_more);
            moreCompact = v.findViewById(R.id.mirror_more_compact);
        }
    }
}
