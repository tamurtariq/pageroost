#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
[[ $EUID == 0 && -c /dev/kvm && -x $1 && -d $2 ]]
[[ ! -S /run/pageroost-api-1000/v1.sock ]] && ! compgen -G '/srv/pageroost-m*' >/dev/null || exit 1
cli=$(realpath "$1")
cache=$(realpath "$2")
shift 2
if (( $# == 0 )); then set -- restore terminal low before full; fi
scratch=$(mktemp -d /var/tmp/pageroost-test.XXXXXXXX)
trap 'unlink "$scratch/input.ext4"; rmdir -- "$scratch"' EXIT
setpriv --reuid=1000 --regid=1000 --clear-groups python3 -IB crates/cli/src/vm/workspace.py \
    "$PWD/tests/review_m27/fixture" python > "$scratch/input.ext4"
for case in "$@"; do
    [[ $case =~ ^(restore|terminal|low|before|full)$ ]] || exit 2
    unshare --mount --propagation private --pid --fork --kill-child --mount-proc bash -ec '
        mount -t tmpfs -o size=16M,mode=755 review-run /run
        if [[ $4 == restore || $4 == terminal ]]; then
            mount --bind "$5" /srv
        else
            mount -t tmpfs -o size=3G,mode=755 review-tmp /srv
        fi
        python3 -IB tests/review_m27/checkpoint.py "${@:1:4}"
        if [[ $4 == restore || $4 == terminal ]]; then unlink /srv/ready; fi
    ' bash "$cli" "$cache" "$scratch/input.ext4" "$case" "$scratch"
done
