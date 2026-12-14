"""Fail unless an APK contains the background checker and the native library.

Pass a path to an APK, or a directory that should contain exactly one
*-android-arm64.apk (searched recursively).
"""

import os
import struct
import sys
import zipfile

MANIFEST_TEXT = (
    "SyncService",
    "BootReceiver",
    "MirrorActivity",
    "android.permission.FOREGROUND_SERVICE_SPECIAL_USE",
    "android.permission.RECEIVE_BOOT_COMPLETED",
    "android.permission.POST_NOTIFICATIONS",
    "android.app.lib_name",
    "git_mirror",
    "PROPERTY_SPECIAL_USE_FGS_SUBTYPE",
)

# aapt2 compiles android:foregroundServiceType="specialUse" into this flag bit.
# The word itself is not stored in the binary manifest.
SPECIAL_USE = 1 << 30
RES_STRING_POOL = 0x0001
RES_XML_START_ELEMENT = 0x0102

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


def iter_chunks(data):
    if len(data) < 8:
        return
    _typ, header, size = struct.unpack_from("<HHI", data, 0)
    end = min(size, len(data))
    offset = header
    while offset + 8 <= end:
        typ, hdr, sz = struct.unpack_from("<HHI", data, offset)
        if sz < 8 or offset + sz > end:
            break
        yield offset, typ, hdr, sz
        offset += sz


def read_len8(data, pos):
    first = data[pos]
    pos += 1
    if first & 0x80:
        first = ((first & 0x7F) << 8) | data[pos]
        pos += 1
    return first, pos


def read_len16(data, pos):
    first = struct.unpack_from("<H", data, pos)[0]
    pos += 2
    if first & 0x8000:
        second = struct.unpack_from("<H", data, pos)[0]
        pos += 2
        first = ((first & 0x7FFF) << 16) | second
    return first, pos


def pool_string(data, pos, utf8):
    if utf8:
        _utf16_len, pos = read_len8(data, pos)
        nbytes, pos = read_len8(data, pos)
        return data[pos:pos + nbytes].decode("utf-8", "replace")
    nchars, pos = read_len16(data, pos)
    return data[pos:pos + nchars * 2].decode("utf-16le", "replace")


def pool_strings(data, offset, header):
    count, _styles, flags, strings_start, _styles_start = struct.unpack_from("<IIIII", data, offset + 8)
    if count > 100000 or offset + header + count * 4 > len(data):
        return []
    utf8 = flags & 0x100
    out = []
    for i in range(count):
        rel = struct.unpack_from("<I", data, offset + header + i * 4)[0]
        out.append(pool_string(data, offset + strings_start + rel, utf8))
    return out


def string_pool(manifest):
    for offset, typ, hdr, _sz in iter_chunks(manifest):
        if typ == RES_STRING_POOL and hdr >= 28:
            return pool_strings(manifest, offset, hdr)
    return []


def has_special_use(manifest):
    """True when the compiled manifest's foregroundServiceType includes specialUse."""
    try:
        strings = string_pool(manifest)
        for offset, typ, hdr, _sz in iter_chunks(manifest):
            if typ != RES_XML_START_ELEMENT:
                continue
            ext = offset + hdr
            _ns, _name, attr_start, attr_size, attr_count, _id, _cls, _style = struct.unpack_from(
                "<IIHHHHHH", manifest, ext
            )
            if attr_size < 20 or attr_count > 1000:
                continue
            base = ext + attr_start
            for i in range(attr_count):
                at = base + i * attr_size
                _ans, name_i, raw_i, _vsize, _res0, dtype, data = struct.unpack_from("<IIIHBBI", manifest, at)
                name = strings[name_i] if 0 <= name_i < len(strings) else ""
                if name != "foregroundServiceType":
                    continue
                if dtype in (0x10, 0x11) and data & SPECIAL_USE:
                    return True
                raw = strings[raw_i] if 0 <= raw_i < len(strings) else ""
                if "specialUse" in raw:
                    return True
                if dtype == 0x03 and 0 <= data < len(strings) and "specialUse" in strings[data]:
                    return True
    except (struct.error, IndexError, UnicodeError):
        return False
    return False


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
    if not has_special_use(manifest):
        missing.append("specialUse")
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
