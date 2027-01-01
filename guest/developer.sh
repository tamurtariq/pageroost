#!/usr/bin/env bash
# Assemble one offline toolchain. Inputs are trusted Ubuntu packages only.
set -euo pipefail
root=$1
runtime=$2
image=$3
source guest/c-toolchain.sh "$root" "$runtime"
binary /usr/bin/make
binary /usr/bin/grep
printf '%s\n' "$runtime" > "$root/etc/pageroost-runtime"
case "$runtime" in
    c|cpp)
        for exe in /usr/bin/{gcc,as,ld} "$(gcc -print-prog-name=cc1)"; do binary "$exe"; done
        # Only the small, interactive demo is installed. The synthetic search
        # corpus, cache-pressure file and profiling Makefile live in benchmark.
        install -D -m644 guest/demo/main.c "$root/example/main.c"
        install -m644 guest/demo/Makefile "$root/example/Makefile"
        if [[ $runtime == cpp ]]; then
            major=$(gcc -dumpversion)
            prefix=${PAGEROOST_CPP_ROOT:-}
            if [[ -z $prefix && ! -x /usr/bin/g++-$major ]]; then
                # Stage Ubuntu's packages as the unprivileged builder. No apt
                # install, postinst scripts or new packages on the host.
                [[ $EUID != 0 ]] || { echo 'Stage C++ as a normal user.' >&2; exit 1; }
                deb_arch=${multi//_/-}
                version=$(dpkg-query -W -f='${Version}' "gcc-$major-$deb_arch")
                prefix=$(mktemp -d "$image/../cpp.XXXXXXXX")
                trap 'rm -rf -- "$prefix"' EXIT
                echo "Downloading matching Ubuntu C++ $major tools into private staging."
                (
                    cd "$prefix"
                    apt-get download "g++-$major=$version" "g++-$major-$deb_arch=$version" \
                        "libstdc++-$major-dev=$version"
                    for deb in ./*.deb; do dpkg-deb --extract "$deb" .; done
                )
            fi
            cc1plus="$(dirname "$(gcc -print-prog-name=cc1)")/cc1plus"
            binary "$prefix/usr/bin/g++-$major" /usr/bin/g++
            binary "$prefix$cc1plus" "$cc1plus"
            ln -s g++ "$root/usr/bin/c++"
            for base in /usr/include /usr/include/"$multi"; do
                mkdir -p "$root$base/c++"
                cp -a "$prefix$base/c++/$major" "$root$base/c++/"
            done
            # The staged -dev package's linker symlink points outside the
            # extracted packages. Build the link against the guest's own ABI
            # library, which comes from the installed Ubuntu runtime.
            install_file "/usr/lib/$multi/libstdc++.so.6" 644
            ln -sr "$root/usr/lib/$multi/libstdc++.so.6" "$root$gccdir/libstdc++.so"
        fi
        ;;
    python)
        case "${PAGEROOST_LEAN_PYTHON:-0}" in
            0) ;;
            1) touch "$root/etc/pageroost-lean-python" ;;
            *) echo 'PAGEROOST_LEAN_PYTHON must be 0 or 1' >&2; exit 2 ;;
        esac
        version=$(/usr/bin/python3 -I -c 'import sys;print("python%d.%d"%sys.version_info[:2])')
        binary "/usr/bin/$version"
        ln -s "$version" "$root/usr/bin/python3"
        ln -s python3 "$root/usr/bin/python"
        # Exclude site packages, user modules, host bytecode and credentials.
        dpkg-query -L "lib$version-minimal" "lib$version-stdlib" |
        while read -r item; do
            if [[ $item == /usr/lib/"$version"/* && -f $item ]]; then printf '%s\0' "$item"; fi
        done | xargs -0 -r cp -L --parents -t "$root"
        for module in /usr/lib/"$version"/lib-dynload/*.so; do
            if [[ -f $root$module ]]; then libraries "$module"; fi
        done
        # Compile startup imports using only the staged, immutable stdlib.
        /usr/bin/python3 -I -S -B guest/python-cache.py "$root/usr/lib/$version"
        ;;
    shell) ;;
    *) echo "Unknown developer runtime: $runtime" >&2; exit 2 ;;
esac
(cd "$root" && find . -type f -print0 | sort -z | xargs -0 sha256sum) > "$image/bundle.sha256"
printf 'developer %s\n' "$runtime" > "$image/versions"
