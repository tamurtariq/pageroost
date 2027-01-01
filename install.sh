#!/usr/bin/env bash
# Run from the verified Linux release archive. Never elevate the installer.
set -euo pipefail
cd "$(dirname "$(realpath "$0")")"
[[ $# == 0 && $EUID != 0 ]] || { echo 'Run bash install.sh as your normal user.' >&2; exit 2; }
[[ $(uname -sm) == 'Linux x86_64' ]] || { echo 'Linux x86-64 required.' >&2; exit 1; }
[[ -f PACKAGE.sha256 && -x libexec/pageroost ]] || {
    echo 'Use ./pageroost init for a source checkout. install.sh needs the Linux release archive.' >&2
    exit 1
}
sha256sum --check --quiet PACKAGE.sha256
parent="$HOME/.local/share/pageroost"
dest="$parent/0.2.0"
link="$HOME/.local/bin/pageroost"
old=
upgrade=false
if [[ -e "$link" || -L "$link" ]]; then
    if [[ -L "$link" ]]; then old=$(readlink "$link"); fi
    if [[ ( $old == "$parent/0.1.0/pageroost" || $old == "$parent/0.1.1/pageroost" || $old == "$parent/0.1.2/pageroost" || $old == "$parent/0.1.3/pageroost" ) &&
          -f "$old" && ! -L "$old" && -O "$old" ]]; then
        upgrade=true
    elif [[ ! -L "$link" || $(readlink "$link") != "$dest/pageroost" ]]; then
        echo "Refusing to replace $link" >&2
        exit 1
    fi
fi
mkdir -p -m700 "$parent" "$HOME/.local/bin"
exec 8>"$parent/.install.lock"
flock -n 8 || { echo 'Another install is running.' >&2; exit 1; }
if [[ -e "$dest" || -L "$dest" ]]; then
    [[ -d "$dest" && ! -L "$dest" ]] && cmp -s PACKAGE.sha256 "$dest/PACKAGE.sha256" || {
        echo "Refusing to replace a different installation at $dest" >&2
        exit 1
    }
    (cd "$dest" && sha256sum --check --quiet PACKAGE.sha256)
else
    tmp=$(mktemp -d "$parent/.install.XXXXXXXX")
    trap 'rm -rf -- "$tmp"' EXIT
    # Only copy the release inventory. Ignore unrelated files in the extraction directory.
    while read -r digest path; do
        [[ $digest =~ ^[a-f0-9]{64}$ && $path != /* && /$path/ != */../* && -f $path && ! -L $path ]]
        mode=644
        if [[ -x $path ]]; then mode=755; fi
        install -D -m "$mode" -- "$path" "$tmp/$path"
    done < PACKAGE.sha256
    install -m644 PACKAGE.sha256 "$tmp/"
    (cd "$tmp" && sha256sum --check --quiet PACKAGE.sha256)
    mv -T "$tmp" "$dest"
    trap - EXIT
fi
"$dest/pageroost" init
if $upgrade; then
    [[ -L "$link" && $(readlink "$link") == "$old" ]] || exit 1
    ln -sfT "$dest/pageroost" "$link"
elif [[ ! -L $link ]]; then
    ln -sT "$dest/pageroost" "$link"
fi
echo "Installed $link"
