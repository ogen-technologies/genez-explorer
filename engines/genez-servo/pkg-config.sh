#!/bin/sh
# x11-dl writes its pkg-config paths into Rust string literals used by dlopen.
# A local build sysroot must never become a runtime library search directory.
if [ "${CARGO_PKG_NAME:-}" = x11-dl ]; then
    unset PKG_CONFIG_SYSROOT_DIR PKG_CONFIG_PATH PKG_CONFIG_LIBDIR
fi
exec pkg-config "$@"
