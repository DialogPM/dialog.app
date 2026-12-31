#!/usr/bin/env bash
# Keeps the unstripped Rust library of an Android release, so that a crash report can be decoded
# later (scripts/android-symbolicate.sh), and checks the bundle on the way:
#   - the library that goes to the phones is stripped;
#   - the bundle carries its symbol table, which the Play Console reads by itself;
#   - the shipped, symbol and kept libraries have the same build id.
#
#   mobile/tool/keep-native-symbols.sh <bundle.aab> <version>-<code> [ndk directory]
#
# Run by Gradle after every bundleRelease (android/app/build.gradle.kts). Run by hand, it works
# only until the next build replaces mobile/build/chat_bridge/jniLibs/release.
set -euo pipefail
[ $# -ge 2 ] || { echo "usage: $0 <bundle.aab> <version>-<code> [ndk directory]" >&2; exit 2; }
AAB="$1"
RELEASE="$2"
MOBILE="$(cd "$(dirname "$0")/.." && pwd)"
NDK="${3:-$(ls -d "${ANDROID_HOME:-$HOME/Library/Android/sdk}"/ndk/28.* 2>/dev/null | tail -1)}"
LIB=libchat_bridge.so
BUILT="$MOBILE/build/chat_bridge/jniLibs/release"
OUT="$MOBILE/../dist/android/symbols/$RELEASE"

fail() { echo "!! native symbols: $*" >&2; exit 1; }
BIN="$(ls -d "$NDK"/toolchains/llvm/prebuilt/*/bin 2>/dev/null | head -1 || true)"
[ -n "$BIN" ] || fail "no NDK tools in '$NDK'"
[ -f "$AAB" ] || fail "no bundle at $AAB"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

build_id() { "$BIN/llvm-readelf" -n "$1" | sed -n 's/.*Build ID: *//p' | head -1; }
has_symtab() { [ "$("$BIN/llvm-readelf" -SW "$1" | grep -c ' \.symtab ' || true)" -gt 0 ]; }

ABIS="$(unzip -Z1 "$AAB" "base/lib/*/$LIB" | cut -d/ -f3)"
[ -n "$ABIS" ] || fail "$LIB is not in $AAB"
for ABI in $ABIS; do
  unzip -p "$AAB" "base/lib/$ABI/$LIB" > "$TMP/shipped"
  # .sym with SYMBOL_TABLE, .dbg with FULL.
  unzip -p "$AAB" "BUNDLE-METADATA/com.android.tools.build.debugsymbols/$ABI/$LIB.*" > "$TMP/symbols" \
    || fail "$ABI: the bundle carries no symbols of $LIB"
  ID="$(build_id "$TMP/shipped")"
  [ -n "$ID" ] || fail "$ABI: the shipped library has no build id"
  ! has_symtab "$TMP/shipped" || fail "$ABI: the shipped library is not stripped"
  has_symtab "$TMP/symbols" || fail "$ABI: the bundle's symbol file has no symbol table"
  [ "$(build_id "$TMP/symbols")" = "$ID" ] || fail "$ABI: the bundle's symbols are of another build"
  [ -f "$BUILT/$ABI/$LIB" ] || fail "$ABI: no unstripped library in $BUILT"
  has_symtab "$BUILT/$ABI/$LIB" || fail "$ABI: the library in $BUILT has no symbol table"
  [ "$(build_id "$BUILT/$ABI/$LIB")" = "$ID" ] || fail "$ABI: the library in $BUILT is of another build"
  mkdir -p "$OUT/$ABI"
  # Compressed debug sections: smaller on disk, read directly by the NDK's tools.
  "$BIN/llvm-objcopy" --compress-debug-sections=zlib "$BUILT/$ABI/$LIB" "$OUT/$ABI/$LIB"
  echo "==> native symbols kept: $RELEASE $ABI, build id $ID"
done
