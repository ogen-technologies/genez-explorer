#!/bin/sh
# Run as the desktop user. Only APT needs administrative privileges.
set -eu
case "$#:${1:-}" in
    0:|1:--desktop) ;;
    1:--help|1:-h)
        printf '%s\n' 'Usage: sh scripts/install-ubuntu.sh [--desktop]' \
            'Installe le paquet local avec APT. --desktop ajoute un raccourci sur votre bureau.'
        exit 0 ;;
    *) echo 'Usage: sh scripts/install-ubuntu.sh [--desktop]' >&2; exit 2 ;;
esac
if [ "$(id -u)" = 0 ]; then
    echo 'Exécutez ce script sans sudo. APT demandera les droits nécessaires.' >&2
    exit 1
fi

root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$root"
version=$(python3 -B -c 'import tomllib; print(tomllib.load(open("Cargo.toml", "rb"))["workspace"]["package"]["version"])')
package="genez-explorer_${version}_amd64.deb"
if [ ! -f "dist/$package" ] || [ ! -f "dist/$package.sha256" ]; then
    echo "Paquet ou somme de contrôle absent. Exécutez python3 -B scripts/package_deb.py après la compilation." >&2
    exit 1
fi
(
    # APT drops privileges to _apt. Keep the checkout and home directory
    # private and verify the exact copy APT will read. TMPDIR may be private.
    stage=$(mktemp -d /tmp/genez-apt.XXXXXXXXXX)
    trap 'rm -f -- "$stage/$package"; rmdir -- "$stage"' EXIT
    trap 'exit 1' HUP INT TERM
    cat "dist/$package" > "$stage/$package"
    expected=$(cat "dist/$package.sha256")
    actual=$(cd "$stage" && sha256sum -- "$package")
    if [ "$actual" != "$expected" ]; then
        echo "Somme SHA-256 incorrecte pour $package. Installation annulée." >&2
        exit 1
    fi
    metadata=$(dpkg-deb --show --showformat='${Package} ${Version} ${Architecture}' "$stage/$package")
    if [ "$metadata" != "genez-explorer $version amd64" ]; then
        echo "Paquet incompatible. Genez Explorer $version pour amd64 est attendu. Installation annulée." >&2
        exit 1
    fi
    printf 'Paquet vérifié pour installation avec APT — %s\n' "$metadata"
    chmod 0644 "$stage/$package"
    chmod 0711 "$stage"
    sudo apt install --reinstall "$stage/$package"
)
printf '%s\n' 'Ouvrez Genez Explorer depuis le menu des applications ou lancez genez-explorer sans sudo.'

if [ "${1:-}" = --desktop ]; then
    directory=$(xdg-user-dir DESKTOP)
    if [ ! -d "$directory" ] || [ "$directory" -ef "$HOME" ]; then
        echo 'Aucun dossier Bureau distinct configuré. Le lanceur du menu reste disponible.' >&2
        exit 1
    fi
    shortcut="$directory/genez-explorer.desktop"
    if [ -e "$shortcut" ] || [ -L "$shortcut" ]; then
        echo 'Un raccourci existe déjà. Il a été conservé.'
        exit 0
    fi
    temporary=$(mktemp "$directory/.genez-explorer.XXXXXX")
    trap 'rm -f -- "$temporary"' EXIT
    install -m 755 /usr/share/applications/genez-explorer.desktop "$temporary"
    ln -T -- "$temporary" "$shortcut"
    if ! gio set "$shortcut" metadata::trusted true; then
        echo 'Sur le bureau, faites un clic droit sur le raccourci puis choisissez « Autoriser le lancement ».' >&2
    fi
fi
