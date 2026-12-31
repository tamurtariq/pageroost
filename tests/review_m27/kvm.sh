#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
[[ $EUID == 0 && -c /dev/kvm && -x $1 && -d $2 ]]
[[ ! -S /run/pageroost-api-1000/v1.sock ]] && ! compgen -G '/srv/pageroost-m*' >/dev/null || exit 1
cli=$(realpath "$1")
cache=$(realpath "$2")
shift 2
"$cli" doctor --cache "$cache" --runtime python --json
image="$cache/runtimes/python/image"
[[ $(debugfs -R 'cat /etc/pageroost-revision' "$image/rootfs.ext4" 2>/dev/null) == "$(cat "$image/source-revision")" ]]
python3 -IB tests/review_m27/checkpoint.py revision "$cli" "$cache"
if (( $# == 0 )); then set -- restore terminal manifest low before full restart committed dirsync burst; fi
scratch=$(mktemp -d /var/tmp/pageroost-test.XXXXXXXX)
trap 'if [[ -f "$scratch/volume" ]]; then unlink "$scratch/volume"; fi; unlink "$scratch/input.ext4"; rmdir -- "$scratch"' EXIT
for case in "$@"; do
    fixture=fixture
    if [[ $case == burst ]]; then fixture=burst; fi
    setpriv --reuid=1000 --regid=1000 --clear-groups python3 -IB crates/cli/src/vm/workspace.py \
        "$PWD/tests/review_m27/$fixture" python > "$scratch/input.ext4"
    [[ $case =~ ^(restore|terminal|manifest|low|before|full|restart|committed|dirsync|burst)$ ]] || exit 2
    unshare --mount --propagation private --pid --fork --kill-child --mount-proc bash -ec '
        mount -t tmpfs -o size=16M,mode=755 review-run /run
        if [[ $4 =~ ^(manifest|restart|committed|dirsync)$ ]]; then
            truncate -s 0 "$5/volume"
            truncate -s 3G "$5/volume"
            mkfs.ext4 -q -F -m 0 -L pr-fault "$5/volume"
            mount -o loop "$5/volume" /srv
            export PR_TEST_VOLUME="$5/volume"
        elif [[ $4 == restore || $4 == terminal ]]; then
            mount --bind "$5" /srv
        else
            mount -t tmpfs -o size=3G,mode=755 review-tmp /srv
        fi
        python3 -IB tests/review_m27/checkpoint.py "${@:1:4}"
        if [[ $4 == restore || $4 == terminal ]]; then unlink /srv/ready; fi
    ' bash "$cli" "$cache" "$scratch/input.ext4" "$case" "$scratch"
done
