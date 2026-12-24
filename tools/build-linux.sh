#!/usr/bin/env bash
# Builds a dm3DView for other people's computers: it runs on every 64-bit Linux with glibc 2.17
# (2012) or newer, not only on systems as new as this one.
#
#   tools/build-linux.sh         writes target/linux/dm3DView
#
# A program asks for the glibc it was linked with. So this one is linked with the glibc of
# CentOS 7, the oldest that Rust supports: two official packages, checked by their SHA-256,
# fetched once into .sysroot/ (5 MB). Nothing is installed in the system. For your own computer
# tools/install.sh is enough.
#
# Needs: curl, python3, cpio, a C and C++ compiler.
set -euo pipefail
cd "$(dirname "$0")/.."
PATH="$HOME/.cargo/bin:$PATH"
[ "$(uname -m)" = x86_64 ] || { echo "Only for 64-bit PCs (x86_64)." >&2; exit 1; }

FROM=https://vault.centos.org/7.9.2009/os/x86_64/Packages
OLD=$PWD/.sysroot/glibc-2.17
if [ ! -f "$OLD/usr/lib64/crt1.o" ]; then
    mkdir -p .sysroot/dl
    rm -rf .sysroot/new
    mkdir .sysroot/new
    while read -r sum name; do
        file=.sysroot/dl/$name
        if [ ! -s "$file" ]; then
            curl -fsSL -o "$file.part" "$FROM/$name"
            mv "$file.part" "$file"
        fi
        echo "$sum  $file" | sha256sum -c --quiet -
        # An .rpm is some headers and then a cpio archive packed with xz.
        python3 -I -c '
import lzma, sys
b = open(sys.argv[1], "rb").read()
sys.stdout.buffer.write(lzma.decompress(b[b.index(b"\xfd7zXZ\0"):]))' "$file" |
            (cd .sysroot/new && cpio -idm --no-absolute-filenames --quiet)
    done <<'END'
49eb081de1ddd13f5440abdbb3b42cdd01d11b74d624793ae1b80a1cf432551b glibc-2.17-317.el7.x86_64.rpm
57e04523b12c9aa5a0632cbfa2ff13e33f1ecec5e6bd0b609a77d9c24cebf8c4 glibc-devel-2.17-317.el7.x86_64.rpm
END
    rm -rf "$OLD"
    mv .sysroot/new "$OLD"
fi

# Messages of the libraries would otherwise carry the name of this computer's user.
export CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}/registry/src/="
# Only the last step, the link, needs to know. The compiler still offers its own libstdc++, which
# wants a newer glibc; the program does not use it, so that is no error.
ARGS=(--sysroot="$OLD" -B"$OLD/usr/lib64" -L"$OLD/usr/lib64" -L"$OLD/lib64" -Wl,--allow-shlib-undefined)
cargo rustc --profile dist -p dm3dview "$@" -- "${ARGS[@]/#/-Clink-arg=}"

EXE=target/dist/dm3DView
newest=$(objdump -T "$EXE" | grep -oE 'GLIBC_[0-9.]+' | sort -Vu | tail -1)
if [ "$(printf '%s\n' GLIBC_2.17 "$newest" | sort -V | tail -1)" != GLIBC_2.17 ]; then
    echo "The program asks for $newest:" >&2
    objdump -T "$EXE" | grep -F "$newest" >&2
    exit 1
fi
if objdump -p "$EXE" | grep 'NEEDED.*libstdc++'; then
    echo "The program needs libstdc++, which may be too old elsewhere." >&2
    exit 1
fi
mkdir -p target/linux
cp "$EXE" target/linux/dm3DView
echo "Done: target/linux/dm3DView (asks for $newest or newer)"
