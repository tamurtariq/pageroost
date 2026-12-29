#!/bin/bash
# Called by guest/build.sh with a newly created root. Use trusted Ubuntu tools only.
set -euo pipefail
root=$1
mkdir -p "$root/fixture"
# Sparse diagnostic file for the optional M3 cache pressure trace.
if [[ ${PAGEROOST_M3:-0} == 1 ]]; then
    truncate -s 1088M "$root/fixture/cache"
fi
cp bench/fixtures/m2/{Makefile,main.c} "$root/fixture"
if [[ ${PAGEROOST_M10:-0} == 1 ]]; then
    sed -i -e 's|/usr/bin/gcc |/sbin/pr-tool Gcc |' -e 's|/usr/bin/ld |/sbin/pr-tool Link |' "$root/fixture/Makefile"
fi
cp -L "$(gcc -print-file-name=crt1.o)" "$root/fixture/crt1.o"
for bin in /usr/bin/{gcc,as,ld,make,grep} "$(gcc -print-prog-name=cc1)"; do
    install -D -m755 "$bin" "$root$bin"
    while read -r lib; do
        install -D -m755 "$lib" "$root$lib"
    done < <(ldd "$bin" | awk '$2=="=>" && $3 ~ /^\// {print $3} $1 ~ /^\// {print $1}')
done
# One matching line per 4 KiB. The fixed-width sequence prevents identical pages.
python3 - "$root/fixture/corpus" <<'PY'
import sys
with open(sys.argv[1], "wb") as out:
    for n in range(65536):
        record = f"page={n:05d} PR-MATCH ".encode()
        out.write(record + b"x" * (4095-len(record)) + b"\n")
PY
(gcc -dumpfullversion; make --version; grep --version; ld --version) > "$root/fixture/versions"
(cd "$root" && find . -type f -print0 | sort -z | xargs -0 sha256sum) > "$2/bundle.sha256"
cp "$root/fixture/versions" "$2/versions"
