#!/bin/bash
# Builds the release APK, adds the background service, signs it, and refuses a broken package.
# Expects ANDROID_HOME, ANDROID_NDK_ROOT, a JDK, and cargo-apk 0.10.0 on PATH.
# VERSION, when set, is the file name (a tag, or 0.6.0-dev). The APK's own version comes from Cargo.toml.
set -euo pipefail

cd "$(dirname "$0")/../.."

if [[ -z "${ANDROID_HOME:-}" && -n "${ANDROID_SDK_ROOT:-}" ]]; then
  ANDROID_HOME="$ANDROID_SDK_ROOT"
fi
: "${ANDROID_HOME:?ANDROID_HOME is not set}"
: "${ANDROID_NDK_ROOT:?ANDROID_NDK_ROOT is not set}"

if [[ -z "${VERSION:-}" ]]; then
  VERSION="$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2)"
fi

case "$(uname -s)" in
  Linux) host="linux-x86_64" ;;
  Darwin) host="darwin-x86_64" ;;
  *) host="linux-x86_64" ;;
esac
ndk_bin="$ANDROID_NDK_ROOT/toolchains/llvm/prebuilt/$host/bin"
# NDK r27 ships llvm-ranlib, not aarch64-linux-android-ranlib. openssl-sys
# otherwise configures that missing name and `make install_dev` exits 127.
ranlib="$ndk_bin/llvm-ranlib"
test -x "$ranlib"

# `cargo apk build` rejects Cargo flags such as --locked. `cargo apk -- build` forwards them
# and still compiles against the NDK. This script packages the APK itself.
# bash `export` rejects a name containing '-'. cc checks that form first, then the
# underscore form. `env` can set either, so OpenSSL's install step runs llvm-ranlib.
env \
  "RANLIB_aarch64-linux-android=$ranlib" \
  "RANLIB_aarch64_linux_android=$ranlib" \
  cargo apk -- build --release --lib --locked

so="$(find target -path '*aarch64-linux-android/release/libgit_mirror.so' -print -quit)"
test -n "$so"
nm="$ndk_bin/llvm-nm"
test -x "$nm"
"$nm" -D --defined-only "$so" | grep -q 'android_main'
"$nm" -D --defined-only "$so" | grep -q 'ANativeActivity_onCreate'
"$nm" -D --defined-only "$so" | grep -q 'Java_com_saad1430_gitmirror_SyncService_nativeStart'

bt="$ANDROID_HOME/build-tools/35.0.0"
if [[ ! -x "$bt/aapt2" ]]; then
  bt="$(find "$ANDROID_HOME/build-tools" -mindepth 1 -maxdepth 1 -type d | sort -V | tail -n 1)"
fi
jar="$ANDROID_HOME/platforms/android-35/android.jar"
test -x "$bt/aapt2"
test -x "$bt/d8"
test -x "$bt/zipalign"
test -x "$bt/apksigner"
test -f "$jar"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/classes" "$work/dex"

javac -classpath "$jar" -d "$work/classes" \
  packaging/android/java/com/saad1430/gitmirror/*.java
"$bt/d8" --min-api 26 --output "$work/dex" "$work/classes/com/saad1430/gitmirror/"*.class
test -f "$work/dex/classes.dex"

python3 packaging/android/write_manifest.py "$work/AndroidManifest.xml"
"$bt/aapt2" link \
  --manifest "$work/AndroidManifest.xml" \
  -I "$jar" \
  -o "$work/base.apk" \
  --min-sdk-version 26 \
  --target-sdk-version 35

mkdir -p "$work/add/lib/arm64-v8a"
cp "$so" "$work/add/lib/arm64-v8a/libgit_mirror.so"
cp "$work/dex/classes.dex" "$work/add/classes.dex"
(
  cd "$work/add"
  zip -r "$work/base.apk" classes.dex lib
)

"$bt/zipalign" -p -f 4 "$work/base.apk" "$work/aligned.apk"
"$bt/apksigner" sign \
  --ks packaging/android/git-mirror.keystore \
  --ks-pass pass:git-mirror \
  --key-pass pass:git-mirror \
  --ks-key-alias git-mirror \
  --out "$work/signed.apk" \
  "$work/aligned.apk"
"$bt/apksigner" verify "$work/signed.apk"

mkdir -p dist
dest="dist/Git-Mirror-${VERSION}-android-arm64.apk"
cp "$work/signed.apk" "$dest"
python3 packaging/android/check_apk.py "$dest"
echo "APK ready: $dest"
