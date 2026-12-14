"""Write the manifest the release APK is built from.

cargo-apk can name one activity and cannot declare a service, so the release
script packages this manifest itself. versionCode matches cargo-apk: apk id 1
in the top byte, then major, minor, patch. 0.6.0 is 16778752.
"""

import re
import sys


def version_parts(version):
    parts = []
    for piece in version.replace("-", ".").replace("+", ".").split("."):
        if not piece.isdigit():
            break
        parts.append(int(piece))
        if len(parts) == 3:
            return parts
    raise SystemExit("could not read a major.minor.patch version from %r" % version)


def package_version():
    text = open("Cargo.toml", encoding="utf-8").read()
    match = re.search(r'(?m)^version\s*=\s*"([^"]+)"', text)
    if not match:
        raise SystemExit("Cargo.toml has no version")
    return match.group(1)


def main():
    if len(sys.argv) != 2:
        raise SystemExit("usage: write_manifest.py AndroidManifest.xml")
    version = package_version()
    major, minor, patch = version_parts(version)
    code = (1 << 24) | (major << 16) | (minor << 8) | patch
    xml = """<?xml version="1.0" encoding="utf-8"?>
<manifest xmlns:android="http://schemas.android.com/apk/res/android"
    package="com.saad1430.gitmirror"
    android:versionCode="%d"
    android:versionName="%s">
    <uses-sdk android:minSdkVersion="26" android:targetSdkVersion="35" />
    <uses-permission android:name="android.permission.INTERNET" />
    <uses-permission android:name="android.permission.FOREGROUND_SERVICE" />
    <uses-permission android:name="android.permission.FOREGROUND_SERVICE_SPECIAL_USE" />
    <uses-permission android:name="android.permission.POST_NOTIFICATIONS" />
    <uses-permission android:name="android.permission.RECEIVE_BOOT_COMPLETED" />
    <application
        android:hasCode="true"
        android:label="Git-Mirror"
        android:extractNativeLibs="true">
        <activity
            android:name="com.saad1430.gitmirror.MirrorActivity"
            android:configChanges="orientation|keyboardHidden|screenSize"
            android:exported="true"
            android:label="Git-Mirror">
            <meta-data android:name="android.app.lib_name" android:value="git_mirror" />
            <intent-filter>
                <action android:name="android.intent.action.MAIN" />
                <category android:name="android.intent.category.LAUNCHER" />
            </intent-filter>
        </activity>
        <service
            android:name="com.saad1430.gitmirror.SyncService"
            android:exported="false"
            android:foregroundServiceType="specialUse|dataSync"
            android:stopWithTask="false">
            <property
                android:name="android.app.PROPERTY_SPECIAL_USE_FGS_SUBTYPE"
                android:value="Scheduled checks that copy GitHub releases into your repositories" />
        </service>
        <receiver
            android:name="com.saad1430.gitmirror.BootReceiver"
            android:exported="true">
            <intent-filter>
                <action android:name="android.intent.action.BOOT_COMPLETED" />
                <action android:name="android.intent.action.MY_PACKAGE_REPLACED" />
            </intent-filter>
        </receiver>
    </application>
</manifest>
""" % (code, version)
    with open(sys.argv[1], "w", encoding="utf-8", newline="\n") as out:
        out.write(xml)


if __name__ == "__main__":
    main()
