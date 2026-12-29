# Sourced by the production build. Keep compiler diagnostics in distributed
# binaries independent of the checkout, local account and Cargo cache.
GENEZ_TOOLING=${GENEZ_TOOLING:-"$GENEZ_WORKSPACE/.tooling"}
export GENEZ_TOOLING
export CARGO_HOME=${CARGO_HOME:-"$GENEZ_TOOLING/cargo-home"}
export PATH="$GENEZ_TOOLING/rust/bin:$PATH"
export UV_OFFLINE=1
export UV_NO_SYNC=1

# Cargo's encoded form also represents checkout names containing spaces.
separator=$(printf '\037')
flags=${CARGO_ENCODED_RUSTFLAGS:-}
if [ -z "$flags" ] && [ -n "${RUSTFLAGS:-}" ]; then
    flags=$(printf '%s' "$RUSTFLAGS" | tr ' ' '\037')
fi
for prefix in "$GENEZ_WORKSPACE" "$GENEZ_TOOLING" "$CARGO_HOME" "${GENEZ_SERVO_CARGO_HOME:-}" \
              "${CARGO_TARGET_DIR:-}" "${GENEZ_SERVO_TARGET_DIR:-}"; do
    [ -n "$prefix" ] || continue
    flags="${flags:+$flags$separator}--remap-path-prefix=$prefix=/usr/src/genez-explorer"
done
export CARGO_ENCODED_RUSTFLAGS="$flags"
unset RUSTFLAGS
