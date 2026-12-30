#!/usr/bin/env bash
# Trusted local projects only. The jailer needs a private mount namespace.
set -euo pipefail
image=${PAGEROOST_IMAGE:-ghcr.io/tamurtariq/pageroost:0.1.1}
profile=$(dirname "$(realpath "$0")")/../docker/seccomp.json
args=(--rm --network none --device /dev/kvm --cap-add SYS_ADMIN
      --security-opt "seccomp=$profile"
      --memory 2560m --memory-swap 2560m --pids-limit 96 --stop-timeout 20)
security=$(docker info --format '{{json .SecurityOptions}}')
if [[ $security == *apparmor* ]]; then
    args+=(--security-opt apparmor=pageroost-m19)
fi
case $# in
    0) exec docker run "${args[@]}" "$image" demo ;;
    1)
        dir=$(realpath -e -- "$1")
        [[ -d $dir && $dir != / && $dir != *,* ]] || { echo 'Use a project directory without commas.' >&2; exit 2; }
        exec docker run "${args[@]}" --mount "type=bind,source=$dir,target=/workspace,readonly,bind-recursive=disabled" "$image" check ;;
    *) echo 'Usage: bash scripts/run-container.sh [trusted-project]' >&2; exit 2 ;;
esac
