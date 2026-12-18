package com.saad1430.gitmirror;

import android.graphics.Canvas;
import android.view.HapticFeedbackConstants;
import android.view.View;
import android.widget.TextView;

import androidx.annotation.NonNull;
import androidx.core.widget.NestedScrollView;
import androidx.recyclerview.widget.DefaultItemAnimator;
import androidx.recyclerview.widget.GridLayoutManager;
import androidx.recyclerview.widget.ItemTouchHelper;
import androidx.recyclerview.widget.RecyclerView;
import androidx.swiperefreshlayout.widget.SwipeRefreshLayout;

import com.google.android.material.chip.Chip;
import com.google.android.material.progressindicator.LinearProgressIndicator;

import org.json.JSONArray;
import org.json.JSONObject;

import java.util.List;

/** The home page: account prompt, what is happening now, and one card per mirror. */
final class MirrorsPage {
    final View root;
    private final MainActivity activity;
    private final View connectCard;
    private final TextView connectTitle;
    private final TextView connectBody;
    private final TextView statusTitle;
    private final TextView statusDetail;
    private final LinearProgressIndicator statusProgress;
    private final Chip meteredChip;
    private final Chip batteryChip;
    private final SwipeRefreshLayout refresh;
    private final View empty;
    private final MirrorAdapter adapter;
    private final View updateCard;
    private final TextView updateTitle;
    private final TextView updateBody;
    private final LinearProgressIndicator updateProgress;
    private final com.google.android.material.button.MaterialButton updateGet;
    private JSONObject update;
    private String lastMirrors = "";
    private final GridLayoutManager grid;
    private final RecyclerView list;
    private final NestedScrollView scroller;
    /** A card is being dragged: the list must not be rebuilt under the finger. */
    private boolean dragging;
    /** The new order was sent to the engine; wait for a state that shows it before rebuilding the list. */
    private boolean saving;
    private int staleStates;
    private List<String> orderAtGrab;

    MirrorsPage(MainActivity activity, View root) {
        this.activity = activity;
        this.root = root;
        connectCard = root.findViewById(R.id.connect_card);
        connectTitle = root.findViewById(R.id.connect_title);
        connectBody = root.findViewById(R.id.connect_body);
        statusTitle = root.findViewById(R.id.status_title);
        statusDetail = root.findViewById(R.id.status_detail);
        statusProgress = root.findViewById(R.id.status_progress);
        meteredChip = root.findViewById(R.id.status_metered);
        batteryChip = root.findViewById(R.id.status_battery);
        empty = root.findViewById(R.id.mirror_empty);

        updateCard = root.findViewById(R.id.update_card);
        updateTitle = root.findViewById(R.id.update_title);
        updateBody = root.findViewById(R.id.update_body);
        updateProgress = root.findViewById(R.id.update_progress);
        updateGet = root.findViewById(R.id.update_get);
        root.findViewById(R.id.update_get).setOnClickListener(v -> {
            if (update != null) {
                activity.updateAction(update);
            }
        });
        root.findViewById(R.id.update_later).setOnClickListener(v -> {
            if (update != null) {
                activity.dismissUpdate(update.optString("version"));
                updateCard.setVisibility(View.GONE);
            }
        });

        root.findViewById(R.id.connect_sign_in).setOnClickListener(v -> activity.startSignIn());
        root.findViewById(R.id.connect_token).setOnClickListener(v -> activity.showTokenDialog());

        list = root.findViewById(R.id.mirror_list);
        scroller = root.findViewById(R.id.mirrors_scroll);
        // Pull the page down at the top to check every mirror, like pressing "Check now"
        refresh = (SwipeRefreshLayout) root;
        refresh.setOnRefreshListener(() -> {
            JSONObject s = activity.state;
            if (s != null && s.optBoolean("busy")) {
                activity.message("A check is already running.");
            } else {
                activity.checkNow(null);
            }
            // The status card above shows the check itself, so the spinner only has to confirm the pull
            refresh.postDelayed(() -> refresh.setRefreshing(false), 700);
        });
        grid = new GridLayoutManager(activity, 1);
        list.setLayoutManager(grid);
        // The page scrolls as a whole (see page_mirrors.xml); the list just lays its cards out
        list.setNestedScrollingEnabled(false);
        list.setItemAnimator(null); // cards are rebound every second; animations would flicker
        adapter = new MirrorAdapter(activity);
        list.setAdapter(adapter);
        new ItemTouchHelper(dragCallback).attachToRecyclerView(list);
    }

    /** Press and hold a card, then move it: the mirrors are checked in the order they are listed. */
    private final ItemTouchHelper.Callback dragCallback = new ItemTouchHelper.Callback() {
        @Override
        public boolean isLongPressDragEnabled() {
            return !adapter.isSelecting() && adapter.count() > 1;
        }

        @Override
        public boolean isItemViewSwipeEnabled() {
            return false;
        }

        @Override
        public int getMovementFlags(@NonNull RecyclerView rv, @NonNull RecyclerView.ViewHolder vh) {
            int flags = ItemTouchHelper.UP | ItemTouchHelper.DOWN;
            if (grid.getSpanCount() > 1) {
                flags |= ItemTouchHelper.LEFT | ItemTouchHelper.RIGHT;
            }
            return makeMovementFlags(flags, 0);
        }

        @Override
        public boolean onMove(@NonNull RecyclerView rv, @NonNull RecyclerView.ViewHolder from, @NonNull RecyclerView.ViewHolder to) {
            adapter.move(from.getBindingAdapterPosition(), to.getBindingAdapterPosition());
            return true;
        }

        @Override
        public void onSwiped(@NonNull RecyclerView.ViewHolder vh, int direction) {}

        @Override
        public void onSelectedChanged(RecyclerView.ViewHolder vh, int actionState) {
            super.onSelectedChanged(vh, actionState);
            if (vh != null && actionState == ItemTouchHelper.ACTION_STATE_DRAG) {
                dragging = true;
                refresh.setEnabled(false); // pulling a card down must not start a check
                saving = false;
                orderAtGrab = adapter.order();
                list.setItemAnimator(new DefaultItemAnimator()); // so the other cards slide out of the way
                vh.itemView.performHapticFeedback(HapticFeedbackConstants.LONG_PRESS);
                vh.itemView.animate().scaleX(1.03f).scaleY(1.03f).setDuration(120).start();
            }
        }

        @Override
        public void clearView(@NonNull RecyclerView rv, @NonNull RecyclerView.ViewHolder vh) {
            super.clearView(rv, vh);
            vh.itemView.animate().scaleX(1f).scaleY(1f).setDuration(120).start();
            if (dragging) {
                dragging = false;
                refresh.setEnabled(true);
                saveOrder();
            }
        }

        @Override
        public void onChildDraw(@NonNull Canvas c, @NonNull RecyclerView rv, @NonNull RecyclerView.ViewHolder vh,
                                float dX, float dY, int actionState, boolean active) {
            super.onChildDraw(c, rv, vh, dX, dY, actionState, active);
            if (active && actionState == ItemTouchHelper.ACTION_STATE_DRAG) {
                scrollWithCard(vh.itemView);
            }
        }
    };

    /** The whole page scrolls (not the list), so the list can't scroll for a card held at the screen's edge: do it here. */
    private void scrollWithCard(View card) {
        float density = card.getResources().getDisplayMetrics().density;
        int[] cardPos = new int[2];
        int[] pagePos = new int[2];
        card.getLocationOnScreen(cardPos);
        scroller.getLocationOnScreen(pagePos);
        int edge = Math.round(72 * density);
        int step = Math.max(1, Math.round(6 * density));
        if (cardPos[1] < pagePos[1] + edge) {
            scroller.scrollBy(0, -step);
        } else if (cardPos[1] + card.getHeight() > pagePos[1] + scroller.getHeight() - edge) {
            scroller.scrollBy(0, step);
        }
    }

    private void saveOrder() {
        List<String> now = adapter.order();
        if (now.equals(orderAtGrab)) {
            endDrag();
            return;
        }
        saving = true;
        staleStates = 0;
        activity.background(() -> Native.request("reorder", Native.args("order", new JSONArray(now))),
                v -> activity.refresh(),
                err -> {
                    endDrag();
                    activity.message(err);
                    activity.refresh();
                });
    }

    private void endDrag() {
        dragging = false;
        refresh.setEnabled(true);
        saving = false;
        orderAtGrab = null;
        list.setItemAnimator(null); // cards are rebound every second; animations would flicker
        lastMirrors = ""; // show whatever the engine says next
    }

    private static boolean sameOrder(JSONArray mirrors, List<String> order) {
        if (mirrors.length() != order.size()) {
            return false;
        }
        for (int i = 0; i < mirrors.length(); i++) {
            JSONObject m = mirrors.optJSONObject(i);
            if (m == null || !order.get(i).equals(m.optString("dst"))) {
                return false;
            }
        }
        return true;
    }

    // ---------- picking several mirrors to remove ----------

    boolean isSelecting() {
        return adapter.isSelecting();
    }

    int selectedCount() {
        return adapter.selectedCount();
    }

    int mirrorCount() {
        return adapter.count();
    }

    void startSelecting(String first) {
        adapter.startSelecting(first);
    }

    void stopSelecting() {
        adapter.stopSelecting();
    }

    void selectAll() {
        adapter.selectAll();
    }

    void removeSelected() {
        adapter.removeSelected();
    }

    /** Mirror cards per row: one on a phone held upright, more on wide screens. */
    void setColumns(int columns) {
        if (grid.getSpanCount() != columns) {
            grid.setSpanCount(columns);
        }
        adapter.notifyDataSetChanged(); // the screen turned: a switched-off mirror is short in portrait only
    }

    void update(JSONObject s) {
        updateConnect(s);
        updateStatus(s);
        showUpdate(s);

        JSONArray mirrors = s.optJSONArray("mirrors");
        if (mirrors == null) {
            mirrors = new JSONArray();
        }
        String raw = mirrors.toString();
        // While a card is held, or until the engine reports the order that was just saved, the list stays as it is
        boolean hold = dragging;
        if (saving) {
            if (sameOrder(mirrors, adapter.order()) || ++staleStates > 5) {
                endDrag();
            } else {
                hold = true;
            }
        }
        if (!hold && !raw.equals(lastMirrors)) {
            lastMirrors = raw;
            adapter.set(mirrors);
        }
        empty.setVisibility(mirrors.length() == 0 ? View.VISIBLE : View.GONE);
    }

    private void showUpdate(JSONObject s) {
        update = s.optJSONObject("update");
        String version = update == null ? null : MainActivity.optString(update, "version");
        if (version == null || activity.isUpdateDismissed(version)) {
            updateCard.setVisibility(View.GONE);
            return;
        }
        updateCard.setVisibility(View.VISIBLE);
        boolean hasApk = !update.isNull("download");
        ApkUpdater.State st = hasApk ? ApkUpdater.state(activity, version) : ApkUpdater.State.AVAILABLE;
        String title = "Git Mirror " + version + (update.optBoolean("prerelease") ? " (pre-release)" : "");
        updateProgress.setVisibility(st == ApkUpdater.State.DOWNLOADING ? View.VISIBLE : View.GONE);
        updateGet.setEnabled(true);
        switch (st) {
            case DOWNLOADING: {
                int pct = ApkUpdater.percent();
                title += " is downloading";
                if (pct < 0) {
                    updateProgress.setIndeterminate(true);
                    updateBody.setText("Downloading…");
                } else {
                    updateProgress.setIndeterminate(false);
                    updateProgress.setProgress(pct);
                    updateBody.setText("Downloading… " + pct + "% (" + megabytes(ApkUpdater.downloadedBytes()) + " of "
                            + megabytes(ApkUpdater.totalBytes()) + ")");
                }
                updateGet.setText("Downloading…");
                updateGet.setEnabled(false);
                break;
            }
            case READY:
                title += " is ready to install";
                updateBody.setText("The update is downloaded. Install it whenever you like; it stays here until you do. "
                        + "Your mirrors, settings and sign-in are kept.");
                updateGet.setText("Install");
                break;
            case FAILED:
                title += " could not be downloaded";
                updateBody.setText(ApkUpdater.failure());
                updateGet.setText("Retry");
                break;
            default:
                title += " is available";
                updateBody.setText("You have " + s.optString("version") + ". The update downloads here in the app, then Android asks "
                        + "you to install it. Your mirrors, settings and sign-in are kept.");
                updateGet.setText(hasApk ? "Update" : "Release page");
        }
        updateTitle.setText(title);
    }

    private static String megabytes(long bytes) {
        return bytes < 0 ? "?" : String.format(java.util.Locale.US, "%.1f MB", bytes / 1048576.0);
    }

    private void updateConnect(JSONObject s) {
        boolean tokenSet = s.optBoolean("token_set");
        String account = s.optString("account", "none");
        boolean signInAvailable = s.optBoolean("sign_in_available");
        View signIn = root.findViewById(R.id.connect_sign_in);
        signIn.setVisibility(signInAvailable ? View.VISIBLE : View.GONE);
        TextView token = root.findViewById(R.id.connect_token);
        token.setText(signInAvailable ? "Use a personal access token instead" : "Connect with a personal access token");

        if (!tokenSet) {
            connectCard.setVisibility(View.VISIBLE);
            connectTitle.setText("Connect your GitHub account");
            connectBody.setText("Git Mirror copies releases into repositories you own, so it needs your permission on GitHub. It takes about a minute.");
        } else if (account.equals("bad")) {
            connectCard.setVisibility(View.VISIBLE);
            connectTitle.setText("GitHub didn't accept your sign-in");
            String why = MainActivity.optString(s, "account_message");
            connectBody.setText(why != null ? why : "Connect again to keep your mirrors up to date.");
        } else {
            connectCard.setVisibility(View.GONE);
        }
    }

    private void updateStatus(JSONObject s) {
        boolean busy = s.optBoolean("busy");
        String current = MainActivity.optString(s, "current");
        String next = MainActivity.optString(s, "next_check");
        JSONObject progress = s.optJSONObject("progress");
        int count = s.optJSONArray("mirrors") == null ? 0 : s.optJSONArray("mirrors").length();

        meteredChip.setVisibility(s.optBoolean("metered") ? View.VISIBLE : View.GONE);
        batteryChip.setVisibility(s.optBoolean("battery_saver") ? View.VISIBLE : View.GONE);

        if (busy) {
            statusTitle.setText(current != null ? "Checking " + current : "Checking your mirrors");
            String label = progress == null ? null : MainActivity.optString(progress, "label");
            statusDetail.setText(label != null ? label : "Looking for new releases…");
            statusProgress.setVisibility(View.VISIBLE);
            if (progress != null && !progress.isNull("frac")) {
                int pct = (int) Math.round(progress.optDouble("frac", 0) * 100);
                if (statusProgress.isIndeterminate()) {
                    statusProgress.setVisibility(View.INVISIBLE);
                    statusProgress.setIndeterminate(false);
                    statusProgress.setVisibility(View.VISIBLE);
                }
                statusProgress.setProgressCompat(pct, true);
            } else if (!statusProgress.isIndeterminate()) {
                statusProgress.setVisibility(View.INVISIBLE);
                statusProgress.setIndeterminate(true);
                statusProgress.setVisibility(View.VISIBLE);
            }
        } else {
            statusProgress.setVisibility(View.GONE);
            if (s.optBoolean("creating")) {
                statusTitle.setText("Setting up your new repo");
                statusDetail.setText("Creating it on GitHub…");
            } else if (!s.optBoolean("token_set")) {
                statusTitle.setText("Waiting for your GitHub account");
                statusDetail.setText("Nothing is copied until you connect.");
            } else if (count == 0) {
                statusTitle.setText("Ready");
                statusDetail.setText("Add a mirror to start copying releases.");
            } else {
                statusTitle.setText("Up to date");
                statusDetail.setText(next != null
                        ? "Next check at " + next + ". Tap a mirror's “Check now” to check sooner."
                        : "Waiting for the first check…");
            }
        }
    }
}
