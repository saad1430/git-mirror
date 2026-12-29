package com.saad1430.gitmirror;

import android.Manifest;
import android.net.Uri;
import android.os.Build;
import android.content.Intent;

import androidx.activity.result.ActivityResultLauncher;
import androidx.activity.result.contract.ActivityResultContracts;

import com.google.android.material.dialog.MaterialAlertDialogBuilder;

import java.io.File;
import java.io.IOException;

/**
 * The "where should Git Mirror keep its files?" flow: the first-run question and the Settings option to
 * move later. Git works on real files, so the folder the system picker returns is turned into a path and
 * the app needs "All files access" to use it.
 */
final class StorageSetup {
    private final MainActivity activity;
    private final ActivityResultLauncher<Uri> pickFolder;
    private final ActivityResultLauncher<Intent> accessSettings;
    private final ActivityResultLauncher<String> legacyPermission;

    /** Non-null during the first-run question; called once the engine is running. */
    private Runnable firstRunDone;

    StorageSetup(MainActivity activity) {
        this.activity = activity;
        pickFolder = activity.registerForActivityResult(new ActivityResultContracts.OpenDocumentTree(), this::onFolderPicked);
        accessSettings = activity.registerForActivityResult(
                new ActivityResultContracts.StartActivityForResult(), r -> onAccessReturned());
        legacyPermission = activity.registerForActivityResult(
                new ActivityResultContracts.RequestPermission(), granted -> onAccessReturned());
    }

    // ---------- first run ----------

    void showFirstRun(Runnable done) {
        firstRunDone = done;
        new MaterialAlertDialogBuilder(activity)
                .setTitle("Where should Git Mirror keep its files?")
                .setMessage("Pick a folder and Git Mirror will keep its downloads, logs, cache, state, stats and your "
                        + "backups there, sorted into their own folders.\n\n"
                        + "If you skip this, everything stays in the app's own storage. You can change it later in Settings.")
                .setCancelable(false)
                .setPositiveButton("Choose folder", (d, w) -> chooseFolder())
                .setNegativeButton("Skip (use default)", (d, w) -> finishFirstRun(""))
                .show();
    }

    private void finishFirstRun(String path) {
        Runnable done = firstRunDone;
        firstRunDone = null;
        StorageLocation.save(activity, path);
        GitMirrorApp.startEngine(activity.getApplication());
        if (done != null) {
            done.run();
        }
    }

    // ---------- picking a folder ----------

    /** Asks for access if needed, then opens the system folder picker. */
    void chooseFolder() {
        if (StorageLocation.hasAccess(activity)) {
            pickFolder.launch(null);
            return;
        }
        new MaterialAlertDialogBuilder(activity)
                .setTitle("Allow access to files")
                .setMessage("To keep its files in a folder you choose, Git Mirror needs permission to use shared storage"
                        + (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R
                        ? ". On the next screen, turn on “Allow access to manage all files” for Git Mirror, then come back."
                        : "."))
                .setCancelable(false)
                .setPositiveButton("Continue", (d, w) -> {
                    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                        accessSettings.launch(StorageLocation.accessSettingsIntent(activity));
                    } else {
                        legacyPermission.launch(Manifest.permission.WRITE_EXTERNAL_STORAGE);
                    }
                })
                .setNegativeButton("Cancel", (d, w) -> cancelled())
                .show();
    }

    private void onAccessReturned() {
        if (StorageLocation.hasAccess(activity)) {
            pickFolder.launch(null);
        } else {
            activity.message("Without that permission Git Mirror can't use a folder of your choice.");
            cancelled();
        }
    }

    private void cancelled() {
        if (firstRunDone != null) {
            showFirstRun(firstRunDone); // the question isn't answered until they choose or skip
        }
    }

    private void onFolderPicked(Uri tree) {
        if (tree == null) {
            cancelled();
            return;
        }
        String path = StorageLocation.pathFromTree(tree);
        if (path == null) {
            activity.message("Pick a folder on this phone's storage or an SD card. Cloud folders can't be used.");
            cancelled();
            return;
        }
        String problem = StorageLocation.check(activity, new File(path));
        if (problem != null) {
            activity.message("That folder can't be used: " + problem + ".");
            cancelled();
            return;
        }
        if (firstRunDone != null) {
            finishFirstRun(path);
        } else {
            confirmMove(path);
        }
    }

    // ---------- moving later (Settings) ----------

    /** Moves back to the app's own storage. */
    void useDefault() {
        confirmMove("");
    }

    private void confirmMove(String path) {
        File target = path.isEmpty() ? StorageLocation.privateDir(activity) : new File(path);
        if (target.getAbsoluteFile().equals(StorageLocation.active(activity).getAbsoluteFile())) {
            activity.message("Git Mirror already keeps its files there.");
            return;
        }
        // Copying a folder into itself would never end. (The other way round, moving to a parent folder, is fine.)
        if (!StorageLocation.holdsData(target) && StorageLocation.isInside(target, StorageLocation.active(activity))) {
            activity.message("That folder is inside the one Git Mirror uses now. Pick a folder outside it.");
            return;
        }
        String where = path.isEmpty() ? "the app's own storage" : path;
        String what = StorageLocation.holdsData(target)
                ? "That folder already holds Git Mirror data, so it is used as it is and your current data stays where it is."
                : "Your data (mirrors, history, downloads, logs, cache and stats) is moved there and sorted into "
                + "downloads, logs, cache, state, stats and backup folders. Backups you saved are copied, not removed.";
        new MaterialAlertDialogBuilder(activity)
                .setTitle("Move Git Mirror's files?")
                .setMessage("New location: " + where + "\n\n" + what
                        + "\n\nGit Mirror stops any running check and closes when it's done. Open it again afterwards.")
                .setPositiveButton("Move", (d, w) -> move(path, target))
                .setNegativeButton("Cancel", null)
                .show();
    }

    private void move(String path, File target) {
        androidx.appcompat.app.AlertDialog progress = new MaterialAlertDialogBuilder(activity)
                .setTitle("Moving files…")
                .setMessage("This can take a while if there are many downloads. Please keep the app open.")
                .setCancelable(false)
                .show();
        File from = StorageLocation.active(activity);
        new Thread(() -> {
            String error = null;
            try {
                try {
                    Native.request("shutdown"); // stops the running check before files are copied
                } catch (Native.Failure ignored) {
                }
                StorageLocation.prepare(target);
                boolean copy = !StorageLocation.holdsData(target);
                if (copy) {
                    StorageLocation.copyData(from, target);
                }
                // The new folder is in use from here on; only then is the old copy removed
                StorageLocation.save(activity, path);
                if (copy) {
                    StorageLocation.deleteContents(from, "token", "backup");
                }
            } catch (IOException | RuntimeException e) {
                error = String.valueOf(e.getMessage());
            }
            String failure = error;
            activity.runOnUiThread(() -> {
                progress.dismiss();
                new MaterialAlertDialogBuilder(activity)
                        .setTitle(failure == null ? "Files moved" : "Could not move the files")
                        .setMessage(failure == null
                                ? "Git Mirror keeps its files in " + (path.isEmpty() ? "the app's own storage" : path)
                                + " from now on. It will close now; open it again to continue."
                                : failure + "\n\nYour files were not changed. Git Mirror will close; open it again to continue.")
                        .setCancelable(false)
                        .setPositiveButton("Close", (d, w) -> GitMirrorApp.quit(activity, activity))
                        .show();
            });
        }, "git-mirror-move").start();
    }
}
