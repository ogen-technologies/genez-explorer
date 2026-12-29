#!/bin/sh
# Reproducible local GENEZ GstMSE fork; no package/system installation or Cargo.
set -eu
GENEZ_MSE_OFFLINE=0
GENEZ_MSE_TEST=0
for option in "$@"; do
  case "$option" in
    --offline) GENEZ_MSE_OFFLINE=1 ;;
    --test) GENEZ_MSE_TEST=1 ;;
    *) printf 'Usage: build-local.sh [--offline] [--test]\n' >&2; exit 2 ;;
  esac
done
GENEZ_MSE_SOURCE=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
GENEZ_MSE_ROOT=$(CDPATH= cd -- "$GENEZ_MSE_SOURCE/../../../.." && pwd)
GENEZ_MSE_BUILD=${GENEZ_MSE_BUILD_DIR:-"$GENEZ_MSE_ROOT/.tooling/mse-build"}
GENEZ_MSE_CACHE=${GENEZ_MSE_DOWNLOAD_DIR:-"$GENEZ_MSE_ROOT/.tooling/mse-downloads"}
GENEZ_MSE_DEST=${GENEZ_MSE_LIBRARY_DIR:-"$GENEZ_MSE_ROOT/.tooling/servo-sysroot/usr/lib/x86_64-linux-gnu"}
mkdir -p "$GENEZ_MSE_BUILD/sysroot" "$GENEZ_MSE_CACHE" "$GENEZ_MSE_DEST"
fetch_header_package() {
  archive=$1
  expected=$2
  url=$3
  if [ ! -f "$GENEZ_MSE_CACHE/$archive" ]; then
    if [ "$GENEZ_MSE_OFFLINE" = 1 ]; then
      printf 'Offline GstMSE headers unavailable: %s; run native-mse/build-local.sh once to provision them.\n' "$archive" >&2
      exit 1
    fi
    curl -fsSL "$url" -o "$GENEZ_MSE_CACHE/$archive.partial"
    mv "$GENEZ_MSE_CACHE/$archive.partial" "$GENEZ_MSE_CACHE/$archive"
  fi
  actual=$(sha256sum "$GENEZ_MSE_CACHE/$archive")
  actual=${actual%% *}
  if [ "$actual" != "$expected" ]; then
    printf 'Checksum mismatch: %s\n' "$archive" >&2
    exit 1
  fi
  dpkg-deb -x "$GENEZ_MSE_CACHE/$archive" "$GENEZ_MSE_BUILD/sysroot"
}
if pkg-config --atleast-version=1.28 gstreamer-app-1.0; then
  # The distribution can update its development packages in place.
  # These flags only describe system header directories.
  set -f
  set -- $(pkg-config --cflags gstreamer-app-1.0)
  set +f
else
  # Pinned Ubuntu amd64 headers match the 1.28.2 runtime used by this workspace.
  # GIO's split development package contains the common GLib/GObject headers.
  fetch_header_package libgstreamer1.0-dev.deb \
    73185705f6a50c5381035829c03fde588150c7c5acb35acc0a198bf6f9b1059f \
    https://archive.ubuntu.com/ubuntu/pool/main/g/gstreamer1.0/libgstreamer1.0-dev_1.28.2-1_amd64.deb
  fetch_header_package libgstreamer-plugins-base1.0-dev.deb \
    1de7f9df88023e4c16e14756a5e77fd1e5cff40c0ecac146252fcd4585f8cb55 \
    https://archive.ubuntu.com/ubuntu/pool/main/g/gst-plugins-base1.0/libgstreamer-plugins-base1.0-dev_1.28.2-1ubuntu0.1_amd64.deb
  fetch_header_package libgio-2.0-dev.deb \
    61064485b5aca20235061ba40ad96479b157d01dd665eae5ada1d6ea633082b5 \
    https://archive.ubuntu.com/ubuntu/pool/main/g/glib2.0/libgio-2.0-dev_2.88.0-1ubuntu0.1_amd64.deb
  GENEZ_MSE_INCLUDE="$GENEZ_MSE_BUILD/sysroot/usr/include"
  GENEZ_MSE_ARCH_INCLUDE="$GENEZ_MSE_BUILD/sysroot/usr/lib/x86_64-linux-gnu"
  set -- -I"$GENEZ_MSE_INCLUDE/gstreamer-1.0" \
    -I"$GENEZ_MSE_ARCH_INCLUDE/gstreamer-1.0/include" \
    -I"$GENEZ_MSE_INCLUDE/glib-2.0" -I"$GENEZ_MSE_ARCH_INCLUDE/glib-2.0/include"
fi
# Versioned libraries are sufficient; development symlinks are not installed.
"${CC:-cc}" -std=gnu11 -shared -fPIC -O2 -fvisibility=hidden \
  -DBUILDING_GST_MSE -DGST_USE_UNSTABLE_API '-DG_LOG_DOMAIN="GStreamer-MSE"' \
  -I"$GENEZ_MSE_SOURCE" -I"$GENEZ_MSE_SOURCE/gst/mse" \
  "-ffile-prefix-map=$GENEZ_MSE_ROOT=/usr/src/genez-explorer" "$@" \
  "$GENEZ_MSE_SOURCE"/gst/mse/*.c "$GENEZ_MSE_SOURCE/genez-mse-version.c" \
  -Wl,-soname,libgstmse-genez-1.0.so.0 -Wl,-z,defs \
  -o "$GENEZ_MSE_BUILD/libgstmse-genez-1.0.so.0" \
  -l:libgstapp-1.0.so.0 -l:libgstbase-1.0.so.0 -l:libgstreamer-1.0.so.0 \
  -l:libgobject-2.0.so.0 -l:libglib-2.0.so.0 -lm
if [ "$GENEZ_MSE_TEST" = 1 ]; then
  ffmpeg -v error -f lavfi -i testsrc2=size=64x48:rate=10 -t 3 \
    -c:v libvpx -g 10 -deadline realtime -f webm \
    "$GENEZ_MSE_BUILD/test-video.webm" -y
  ffmpeg -v error -f lavfi -i sine=frequency=440:sample_rate=48000 -t 3 \
    -c:a libopus -f webm "$GENEZ_MSE_BUILD/test-audio.webm" -y
  "${CC:-cc}" -std=gnu11 -O2 -DBUILDING_GST_MSE -DBUILDING_GST_MSE_TEST \
    -DGST_USE_UNSTABLE_API '-DG_LOG_DOMAIN="GStreamer-MSE"' \
    -I"$GENEZ_MSE_SOURCE" -I"$GENEZ_MSE_SOURCE/gst/mse" \
    "-ffile-prefix-map=$GENEZ_MSE_ROOT=/usr/src/genez-explorer" "$@" \
    "$GENEZ_MSE_SOURCE"/gst/mse/*.c "$GENEZ_MSE_SOURCE/test-remove.c" \
    -o "$GENEZ_MSE_BUILD/test-remove" \
    -l:libgstapp-1.0.so.0 -l:libgstbase-1.0.so.0 -l:libgstreamer-1.0.so.0 \
    -l:libgobject-2.0.so.0 -l:libglib-2.0.so.0 -lm
  GENEZ_MSE_TEST_MEDIA="$GENEZ_MSE_BUILD/test-video.webm" \
    GENEZ_MSE_TEST_AUDIO="$GENEZ_MSE_BUILD/test-audio.webm" \
    "$GENEZ_MSE_BUILD/test-remove"
fi
# Atomic replacement also works while an older browser process uses its copy.
install -m 755 "$GENEZ_MSE_BUILD/libgstmse-genez-1.0.so.0" "$GENEZ_MSE_DEST/.libgstmse-genez-1.0.so.0.new"
mv "$GENEZ_MSE_DEST/.libgstmse-genez-1.0.so.0.new" "$GENEZ_MSE_DEST/libgstmse-genez-1.0.so.0"
sha256sum "$GENEZ_MSE_DEST/libgstmse-genez-1.0.so.0"
