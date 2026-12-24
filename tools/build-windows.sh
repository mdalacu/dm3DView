#!/usr/bin/env bash
# Builds dm3DView for 64-bit Windows on Linux: one .exe that needs nothing beside it.
#
#   rustup target add x86_64-pc-windows-gnu
#   sudo apt install g++-mingw-w64-x86-64
#   tools/build-windows.sh       writes target/windows/dm3DView.exe
set -euo pipefail
cd "$(dirname "$0")/.."
PATH="$HOME/.cargo/bin:$PATH"
# Messages of the libraries would otherwise carry the name of this computer's user.
export CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}/registry/src/="
CARGO_ENCODED_RUSTFLAGS+=$'\x1f'"--remap-path-prefix=$PWD/target/="
T=x86_64-pc-windows-gnu
cargo build --profile dist -p dm3dview --target $T "$@"
EXE=target/$T/dist/dm3DView.exe
# A library of the compiler that Windows does not have would stop the program from starting.
if x86_64-w64-mingw32-objdump -p "$EXE" | grep -iE 'DLL Name: (libstdc|libgcc|libwinpthread)'; then
    echo "The program needs the libraries above, which Windows does not have." >&2
    exit 1
fi
# Older linkers (2.41 does, 2.45 with Rust 1.99 does not) take the place of a thread's own data for
# an address and mark it to be moved with the program, which then dies on Windows, though not in
# Wine. A 64-bit program has no other 32-bit addresses to move.
if x86_64-w64-mingw32-objdump -p "$EXE" | grep -c 'HIGHLOW' >/dev/null; then
    echo "This linker spoils the program: it would not start on Windows. A newer binutils-mingw-w64 is needed." >&2
    exit 1
fi
mkdir -p target/windows
cp "$EXE" target/windows/dm3DView.exe
echo "Done: target/windows/dm3DView.exe"
