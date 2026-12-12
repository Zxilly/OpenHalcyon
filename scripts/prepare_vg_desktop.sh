#!/usr/bin/env bash
# Run from the workspace root in Ubuntu WSL (amd64). No package installation or service startup.
# For an unprivileged location set VG_QA_HOME="$HOME/.local/share/oh-vg-qa".
# VG_QA_SERVER may point to an existing Linux openhalcyon binary.
set -euo pipefail
umask 077

home=${VG_QA_HOME:-/opt/oh-vg-qa}
cache=$home/packages
bundle=$home/bundle
[[ $(dpkg --print-architecture) == amd64 ]] || { echo "Expected Ubuntu amd64" >&2; exit 1; }
[[ $home == /* ]] || { echo "VG_QA_HOME must be absolute" >&2; exit 1; }
command -v bwrap >/dev/null || { echo "Missing bubblewrap" >&2; exit 1; }
python3 -c 'import sys; sys.exit(sys.version_info < (3, 11))' || { echo "Need Python 3.11+" >&2; exit 1; }
mkdir -p -- "$cache" "$bundle"

verified() {
    [[ -f $1 && $(sha256sum < "$1") == "$2  -" ]]
}

extract() {
    local deb=$cache/$1.deb hash=$2 path=$3 mirror
    shift 3
    [[ $hash =~ ^[a-f0-9]{64}$ && $path == pool/* ]] || {
        echo "Missing package metadata for $deb. Check the local apt indexes." >&2
        exit 1
    }
    if ! verified "$deb" "$hash"; then
        for mirror in "$@"; do
            if curl -fsSL --proto '=https' --connect-timeout 15 --retry 2 \
                -o "$deb.part" "$mirror/$path" && verified "$deb.part" "$hash"; then
                mv -- "$deb.part" "$deb"
                break
            fi
        done
        verified "$deb" "$hash" || { echo "No verified download for $deb" >&2; exit 1; }
    fi
    dpkg-deb -x "$deb" "$bundle"
}

for name in xvfb xserver-common libxfont2 x11-xkb-utils libxkbfile1 libxdo3 xdotool \
    libfontenc1 libxinerama1; do
    metadata=$(apt-cache --no-all-versions show "$name")
    extract "$name" "$(awk '/^SHA256:/ {print $2}' <<< "$metadata")" \
        "$(awk '/^Filename:/ {print $2}' <<< "$metadata")" \
        https://archive.ubuntu.com/ubuntu https://old-releases.ubuntu.com/ubuntu
done

# WineHQ resolute/main/binary-amd64, pinned from the signed package index.
extract wine 96b0d8eee0d3028bbf919d6a6495b8596af3c67ba68a56f2a35e06ad203d8784 \
    pool/main/w/wine/wine-devel_11.23~resolute-1_amd64.deb https://dl.winehq.org/wine-builds/ubuntu

server=${VG_QA_SERVER:-}
if [[ -z $server ]]; then
    cargo +1.100.0 build --locked --target-dir "$home/target" -p openhalcyon --bin openhalcyon
    server=$home/target/debug/openhalcyon
fi
if [[ ! $server -ef $bundle/openhalcyon ]]; then
    install -m 755 -- "$server" "$bundle/openhalcyon"
fi
for tool in usr/bin/{Xvfb,xkbcomp,xdotool} opt/wine-devel/bin/wine openhalcyon; do
    [[ -x $bundle/$tool ]] || { echo "Missing executable $tool" >&2; exit 1; }
done
printf 'Prepared %s\n' "$bundle"
