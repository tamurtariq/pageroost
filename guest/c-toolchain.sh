#!/usr/bin/env bash
# Common shell utilities, plus C headers and linker files for native builds.
set -euo pipefail
root=$1
runtime=${2:-c}
mkdir -p "$root/usr/bin"
install_file() {
    install -D -m "$2" "$1" "$root$1"
}
binary() {
    install -D -m755 "$1" "$root${2:-$1}"
    libraries "$1"
}
libraries() {
    while read -r lib; do
        install_file "$lib" 755
    done < <(ldd "$1" | awk '$2=="=>" && $3 ~ /^\// {print $3} $1 ~ /^\// {print $1}')
}
tools=(dash mkdir rm cp mv cat echo printf test touch sed awk uname basename dirname)
if [[ $runtime == c || $runtime == cpp ]]; then
    multi=$(gcc -print-multiarch)
    gccdir=$(dirname "$(gcc -print-libgcc-file-name)")
    # Only system development headers, no arbitrary user include trees.
    dpkg-query -L libc6-dev linux-libc-dev | while read -r item; do
        if [[ $item == /usr/include/* && -f $item ]]; then printf '%s\0' "$item"; fi
    done | xargs -0 -r cp -L --parents -t "$root"
    mkdir -p "$root$gccdir"
    cp -a "$gccdir/include" "$root$gccdir/"
    for item in crtbegin.o crtbeginS.o crtend.o crtendS.o libgcc.a libgcc_s.so; do
        install_file "$gccdir/$item" 644
    done
    for item in crt1.o Scrt1.o crti.o crtn.o libc.so libc.so.6 libc_nonshared.a libm.so libm.so.6 libmvec.so.1 libgcc_s.so.1; do
        install_file "/usr/lib/$multi/$item" 644
    done
    install_file "$(gcc -print-file-name=liblto_plugin.so)" 644
    binary "$(gcc -print-prog-name=collect2)"
    ln -s gcc "$root/usr/bin/cc"
    tools+=(ar ranlib)
fi
for tool in "${tools[@]}"; do
    # Some Ubuntu releases use a single multi-call binary for many tools.
    if [[ /usr/bin/$tool -ef /usr/bin/coreutils ]]; then
        [[ -e $root/usr/bin/coreutils ]] || binary /usr/bin/coreutils
        ln "$root/usr/bin/coreutils" "$root/usr/bin/$tool"
    else
        binary "/usr/bin/$tool"
    fi
done
ln -s dash "$root/usr/bin/sh"
ln -s usr/bin "$root/bin"
mkdir -m 1777 "$root/tmp"
