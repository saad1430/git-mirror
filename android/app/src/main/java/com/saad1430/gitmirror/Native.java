package com.saad1430.gitmirror;

import android.content.Context;

import org.json.JSONException;
import org.json.JSONObject;

/**
 * The bridge to the Rust engine. Every request is a method name plus JSON arguments, and the
 * answer is {"ok":true,"value":...} or {"ok":false,"error":"..."}.
 */
final class Native {
    static {
        System.loadLibrary("git_mirror_app");
    }

    private Native() {}

    /** Starts the engine once per process. Returns "" on success, otherwise what went wrong. */
    static native String init(Context context, String dataDir, String privateDir);

    private static native String call(String method, String argsJson);

    /** A request the engine turned down, with a message that can be shown to the user as is. */
    static final class Failure extends Exception {
        Failure(String message) {
            super(message);
        }
    }

    /** Runs a request and returns its value (a JSONObject, JSONArray, String, Number, Boolean or JSONObject.NULL). */
    static Object request(String method, JSONObject args) throws Failure {
        String raw = call(method, args == null ? "{}" : args.toString());
        try {
            JSONObject out = new JSONObject(raw);
            if (!out.optBoolean("ok")) {
                throw new Failure(out.optString("error", "Something went wrong."));
            }
            return out.opt("value");
        } catch (JSONException e) {
            throw new Failure("Unexpected answer from Git Mirror: " + e.getMessage());
        }
    }

    static Object request(String method) throws Failure {
        return request(method, null);
    }

    static JSONObject requestObject(String method, JSONObject args) throws Failure {
        Object value = request(method, args);
        if (value instanceof JSONObject) {
            return (JSONObject) value;
        }
        throw new Failure("Unexpected answer from Git Mirror for " + method + ".");
    }

    static JSONObject requestObject(String method) throws Failure {
        return requestObject(method, null);
    }

    /** Builds an arguments object from key, value pairs: args("dst", "me/repo", "on", true). */
    static JSONObject args(Object... pairs) {
        JSONObject o = new JSONObject();
        try {
            for (int i = 0; i + 1 < pairs.length; i += 2) {
                o.put((String) pairs[i], pairs[i + 1]);
            }
        } catch (JSONException e) {
            throw new IllegalArgumentException(e);
        }
        return o;
    }
}
