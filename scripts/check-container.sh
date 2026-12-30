#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
export PAGEROOST_IMAGE=${1:?pass a local image}
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
docker run --rm --network none "$PAGEROOST_IMAGE" --version | grep -Fx 'pageroost 0.1.1'
if docker run --rm --network none "$PAGEROOST_IMAGE" >"$tmp/out" 2>&1; then exit 1; fi
grep -F 'KVM required' "$tmp/out"
bash scripts/run-container.sh | tee "$tmp/demo"
grep -F 'PASS vector length' "$tmp/demo"
grep -F 'Destroyed app' "$tmp/demo"
cp -r examples/vector "$tmp/project"
bash scripts/run-container.sh "$tmp/project" | tee "$tmp/work"
grep -F 'PASS vector length' "$tmp/work"
diff -r examples/vector "$tmp/project"
printf 'all:\n\t@echo built\ntest:\n\t@echo expected-failure\n\t@exit 1\n' > "$tmp/project/Makefile"
if bash scripts/run-container.sh "$tmp/project" >"$tmp/fail" 2>&1; then exit 1; fi
cat "$tmp/fail"
grep -F 'expected-failure' "$tmp/fail"
ln -s /etc/passwd "$tmp/project/rejected"
if bash scripts/run-container.sh "$tmp/project" >"$tmp/link" 2>&1; then exit 1; fi
grep -F 'links and special files are unsupported' "$tmp/link"
