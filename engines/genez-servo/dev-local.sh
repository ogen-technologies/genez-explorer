#!/bin/sh
# All provisioned dependencies and artifacts survive a restart under .tooling/.
set -eu
GENEZ_SERVO_DIRECTORY=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
GENEZ_WORKSPACE=$(CDPATH= cd -- "$GENEZ_SERVO_DIRECTORY/../.." && pwd)
GENEZ_TOOLING=${GENEZ_TOOLING:-"$GENEZ_WORKSPACE/.tooling"}
GENEZ_SERVO_SYSROOT=${GENEZ_SERVO_SYSROOT:-"$GENEZ_TOOLING/servo-sysroot"}
export PATH="$GENEZ_SERVO_SYSROOT/usr/lib/llvm-21/bin:$GENEZ_TOOLING/rust/bin:/usr/lib/llvm-21/bin:$PATH"
export CARGO_HOME=${GENEZ_SERVO_CARGO_HOME:-"${CARGO_HOME:-$GENEZ_TOOLING/cargo-home}"}
export CARGO_TARGET_DIR=${GENEZ_SERVO_TARGET_DIR:-"$GENEZ_TOOLING/servo-target"}
export CARGO_NET_OFFLINE=true
export CARGO_INCREMENTAL=0
export MOZJS_ARCHIVE=${MOZJS_ARCHIVE:-"$GENEZ_TOOLING/servo-native-downloads/libmozjs-153.3.0-1.tar.gz"}
# A fresh checkout builds against the distribution. Setting a sysroot just
# because the private MSE library exists would hide the system headers.
if [ -f "$GENEZ_SERVO_SYSROOT/usr/lib/x86_64-linux-gnu/pkgconfig/fontconfig.pc" ]; then
    export PKG_CONFIG_PATH="$GENEZ_SERVO_SYSROOT/usr/lib/x86_64-linux-gnu/pkgconfig:$GENEZ_SERVO_SYSROOT/usr/share/pkgconfig${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}"
    export PKG_CONFIG_SYSROOT_DIR="$GENEZ_SERVO_SYSROOT"
    export PKG_CONFIG=${PKG_CONFIG:-"$GENEZ_SERVO_DIRECTORY/pkg-config.sh"}
fi
export LIBCLANG_PATH=${LIBCLANG_PATH:-/usr/lib/llvm-21/lib}
export LD_LIBRARY_PATH="$GENEZ_SERVO_SYSROOT/usr/lib/x86_64-linux-gnu${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
GENEZ_SERVO_ACTION=${1:-check}
if [ "$#" -gt 0 ]; then shift; fi
case "$GENEZ_SERVO_ACTION" in
  check|build|clippy) exec cargo "$GENEZ_SERVO_ACTION" --manifest-path "$GENEZ_SERVO_DIRECTORY/Cargo.toml" --offline --locked "$@" ;;
  test) exec cargo test --manifest-path "$GENEZ_SERVO_DIRECTORY/Cargo.toml" --no-default-features --offline --locked "$@" ;;
  test-runtime) exec cargo test --manifest-path "$GENEZ_SERVO_DIRECTORY/Cargo.toml" --offline --locked "$@" ;;
  run) exec "$CARGO_TARGET_DIR/debug/genez-servo" "$@" ;;
  smoke) exec python3 "$GENEZ_SERVO_DIRECTORY/smoke.py" "$CARGO_TARGET_DIR/debug/genez-servo" "$@" ;;
  *) echo 'Usage: sh dev-local.sh check|build|clippy|test|test-runtime|run|smoke' >&2; exit 2 ;;
esac
