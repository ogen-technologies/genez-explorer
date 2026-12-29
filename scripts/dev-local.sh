#!/bin/sh
# Optional local toolchain/cache restored for this workspace. A normal Rust
# installation remains sufficient; this helper has no network/install effects.
set -eu
GENEZ_WORKSPACE=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
GENEZ_TOOLING=${GENEZ_TOOLING:-"$GENEZ_WORKSPACE/.tooling"}
if [ -x "$GENEZ_TOOLING/rust/bin/cargo" ]; then
    export PATH="$GENEZ_TOOLING/rust/bin:$PATH"
fi
if [ -z "${CARGO_HOME:-}" ] && [ -d "$GENEZ_TOOLING/cargo-home/registry" ]; then
    export CARGO_HOME="$GENEZ_TOOLING/cargo-home"
fi
cd "$GENEZ_WORKSPACE"
exec cargo "$@"
