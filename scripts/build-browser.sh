#!/bin/sh
# Build the provisioned browser offline, then install optimized executables at
# the usual launch paths. Intermediate artifacts are kept unless --clean is set.
set -eu
GENEZ_WORKSPACE=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
GENEZ_BUILD_CLEAN=false
case "${1:-}" in
    "") ;;
    --clean) GENEZ_BUILD_CLEAN=true ;;
    -h|--help)
        printf '%s\n' \
            'Usage: sh scripts/build-browser.sh [--clean]' \
            'Compile Servo, le navigateur et la CLI en profil browser optimisé, hors ligne.' \
            'GENEZ_BUILD_JOBS règle le parallélisme de compilation (2 par défaut).' \
            '--clean supprime ensuite les intermédiaires et conserve les exécutables installés.'
        exit 0
        ;;
    *) printf '%s\n' 'Usage: sh scripts/build-browser.sh [--clean]' >&2; exit 2 ;;
esac
if [ "$#" -gt 1 ]; then
    printf '%s\n' 'Usage: sh scripts/build-browser.sh [--clean]' >&2
    exit 2
fi
GENEZ_BUILD_JOBS=${GENEZ_BUILD_JOBS:-2}
case "$GENEZ_BUILD_JOBS" in
    ''|*[!0-9]*|0)
        printf '%s\n' 'GENEZ_BUILD_JOBS doit être un entier strictement positif.' >&2
        exit 2
        ;;
esac
export CARGO_BUILD_JOBS="$GENEZ_BUILD_JOBS"
cd "$GENEZ_WORKSPACE"
. ./scripts/browser-env.sh
GENEZ_BROWSER_TARGET=${CARGO_TARGET_DIR:-"$GENEZ_WORKSPACE/target"}
GENEZ_BROWSER_SERVO_TARGET=${GENEZ_SERVO_TARGET_DIR:-"$GENEZ_TOOLING/servo-target"}
GENEZ_SOURCES=$(python3 -B scripts/candidate.py)

printf '%s\n' "Compilation optimisée hors ligne avec confinement obligatoire, $CARGO_BUILD_JOBS tâches Cargo simultanées."
# Verify the prebuilt JS runtime before any build script can consume it.
python3 -B scripts/prepare_browser.py --check-archive
sh engines/genez-servo/media-backend/native-mse/build-local.sh --offline
sh engines/genez-servo/dev-local.sh build --profile browser --features production
sh scripts/dev-local.sh build --profile browser --features production --offline --locked \
    -p genez-desktop -p genez-cli

# Reject stale composites before changing any of the launch paths.
python3 -B scripts/candidate.py --check-programs "$GENEZ_BROWSER_TARGET/browser" "$GENEZ_BROWSER_SERVO_TARGET/browser"

GENEZ_INSTALL_DESKTOP="$GENEZ_WORKSPACE/target/debug"
GENEZ_INSTALL_SERVO="$GENEZ_WORKSPACE/.tooling/servo-target/debug"
mkdir -p "$GENEZ_INSTALL_DESKTOP" "$GENEZ_INSTALL_SERVO"
GENEZ_STAGE_DESKTOP="$GENEZ_INSTALL_DESKTOP/.genez-install-$$"
GENEZ_STAGE_CLI="$GENEZ_INSTALL_DESKTOP/.genez-inspect-install-$$"
GENEZ_STAGE_SERVO="$GENEZ_INSTALL_SERVO/.genez-servo-install-$$"
trap 'rm -f "$GENEZ_STAGE_DESKTOP" "$GENEZ_STAGE_CLI" "$GENEZ_STAGE_SERVO"' EXIT
trap 'exit 1' HUP INT TERM

# Stage every executable first, then rename: an interrupted copy cannot replace
# a working browser with a truncated file, including when it is currently open.
install -m 755 "$GENEZ_BROWSER_TARGET/browser/genez" "$GENEZ_STAGE_DESKTOP"
install -m 755 "$GENEZ_BROWSER_TARGET/browser/genez-inspect" "$GENEZ_STAGE_CLI"
install -m 755 "$GENEZ_BROWSER_SERVO_TARGET/browser/genez-servo" "$GENEZ_STAGE_SERVO"
# Keep the installed payload identical whether Cargo caches are retained or cleaned.
strip --strip-unneeded "$GENEZ_STAGE_DESKTOP" "$GENEZ_STAGE_CLI" "$GENEZ_STAGE_SERVO"
mv -f "$GENEZ_STAGE_DESKTOP" "$GENEZ_INSTALL_DESKTOP/genez"
mv -f "$GENEZ_STAGE_CLI" "$GENEZ_INSTALL_DESKTOP/genez-inspect"
mv -f "$GENEZ_STAGE_SERVO" "$GENEZ_INSTALL_SERVO/genez-servo"
if [ "$GENEZ_BUILD_CLEAN" = true ]; then
    sh scripts/clean-local.sh
fi
python3 -B scripts/candidate.py --record "$GENEZ_SOURCES"
printf '%s\n' \
    'Trois exécutables optimisés installés ; lancement : ./target/debug/genez' \
    'Le répertoire debug/ sert de chemin de lancement ; les binaires proviennent du profil browser.'
