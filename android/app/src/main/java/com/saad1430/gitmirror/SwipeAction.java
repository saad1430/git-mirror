package com.saad1430.gitmirror;

import org.json.JSONObject;

/**
 * What swiping a mirror's card can do. The ids are the ones the engine keeps in the settings
 * (swipe_right and swipe_left); see SWIPE_ACTIONS in the Rust store.
 */
enum SwipeAction {
    NONE("none", "Do nothing", 0),
    CHECK("check", "Check now", R.drawable.ic_sync),
    TOGGLE("toggle", "Turn on or off", R.drawable.ic_power),
    OPEN_SRC("open_src", "Open the source repo", R.drawable.ic_open_in_new),
    OPEN_DST("open_dst", "Open my repo on GitHub", R.drawable.ic_open_in_new),
    ISSUES("issues", "Copy issues and PRs on or off", R.drawable.ic_issue),
    SELECT("select", "Select several mirrors", R.drawable.ic_select_all),
    REMOVE("remove", "Remove this mirror", R.drawable.ic_delete);

    final String id;
    final String label;
    final int icon;

    SwipeAction(String id, String label, int icon) {
        this.id = id;
        this.label = label;
        this.icon = icon;
    }

    static SwipeAction of(String id) {
        for (SwipeAction a : values()) {
            if (a.id.equals(id)) {
                return a;
            }
        }
        return NONE;
    }

    static String[] labels() {
        SwipeAction[] all = values();
        String[] out = new String[all.length];
        for (int i = 0; i < all.length; i++) {
            out[i] = all[i].label;
        }
        return out;
    }

    /** The words shown on the card while it is being swiped: they say what the mirror is now, where that matters. */
    String shortLabel(JSONObject mirror) {
        switch (this) {
            case CHECK:
                return "Check now";
            case TOGGLE:
                return mirror != null && !mirror.optBoolean("enabled", true) ? "Turn on" : "Turn off";
            case OPEN_SRC:
                return "Source repo";
            case OPEN_DST:
                return "My repo";
            case ISSUES:
                return mirror != null && mirror.optBoolean("issues") ? "Stop copying issues" : "Copy issues";
            case SELECT:
                return "Select";
            case REMOVE:
                return "Remove";
            default:
                return "";
        }
    }
}
