"""Fail unless an APK contains the background checker and the native library.

Pass a path to an APK, or a directory that should contain exactly one
*-android-arm64.apk (searched recursively).
"""

import os
import sys
import zipfile

MANIFEST_TEXT = (
    "SyncService",
    "BootReceiver",
    "MirrorActivity",
    "specialUse",
    "android.permission.FOREGROUND_SERVICE_SPECIAL_USE",
    "android.permission.RECEIVE_BOOT_COMPLETED",
    "android.permission.POST_NOTIFICATIONS",
    "android.app.lib_name",
    "git_mirror",
    "PROPERTY_SPECIAL_USE_FGS_SUBTYPE",
)

DEX_TEXT = (
    "com/saad1430/gitmirror/SyncService",
    "com/saad1430/gitmirror/BootReceiver",
    "com/saad1430/gitmirror/MirrorActivity",
    "nativeStart",
)

LIB = "lib/arm64-v8a/libgit_mirror.so"
MIN_BYTES = 1_000_000


def contains(blob, text):
    return (
        text.encode("utf-8") in blob
        or text.encode("utf-16le") in blob
        or text.encode("utf-16be") in blob
    )


def apk_paths(args):
    if len(args) == 1 and os.path.isdir(args[0]):
        found = []
        for root, _dirs, files in os.walk(args[0]):
            for name in files:
                if name.endswith("-android-arm64.apk"):
                    found.append(os.path.join(root, name))
        found.sort()
        if len(found) != 1:
            raise SystemExit("expected one Android APK, found %d: %s" % (len(found), found))
        return found
    if not args:
        raise SystemExit("usage: check_apk.py <apk-or-directory>")
    return args


def check(path):
    if not os.path.isfile(path):
        raise SystemExit("APK not found: %s" % path)
    size = os.path.getsize(path)
    if size < MIN_BYTES:
        raise SystemExit("%s is %d bytes; a real Git-Mirror APK is larger" % (path, size))
    if not zipfile.is_zipfile(path):
        raise SystemExit("%s is not a zip APK" % path)
    with zipfile.ZipFile(path) as apk:
        names = apk.namelist()
        if "classes.dex" not in names:
            raise SystemExit("%s has no classes.dex (the background service was not packaged)" % path)
        if LIB not in names:
            raise SystemExit("%s has no %s" % (path, LIB))
        manifest = apk.read("AndroidManifest.xml")
        dex = apk.read("classes.dex")
    missing = [text for text in MANIFEST_TEXT if not contains(manifest, text)]
    if missing:
        raise SystemExit("%s manifest is missing: %s" % (path, ", ".join(missing)))
    missing = [text for text in DEX_TEXT if not contains(dex, text)]
    if missing:
        raise SystemExit("%s classes.dex is missing: %s" % (path, ", ".join(missing)))
    print("ok %s (%d bytes)" % (path, size))


def main():
    for path in apk_paths(sys.argv[1:]):
        check(path)


if __name__ == "__main__":
    main()
