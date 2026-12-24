#!/usr/bin/env bash
# Builds the packages for a release: target/packages/dm3DView-VERSION-{linux,windows}-x86_64.*
# and SHA256SUMS. Publishes nothing.
#
# Needs what tools/build-linux.sh and tools/build-windows.sh need, and zip.
set -euo pipefail
cd "$(dirname "$0")/.."
PATH="$HOME/.cargo/bin:$PATH"
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
tools/build-linux.sh --locked
tools/build-windows.sh --locked

OUT=target/packages
rm -rf "$OUT"
L=dm3DView-$VERSION-linux-x86_64
W=dm3DView-$VERSION-windows-x86_64
mkdir -p "$OUT/$L" "$OUT/$W"
cp -r target/linux/dm3DView tools/install.sh tools/dm3dview LICENSE "$OUT/$L/"
python3 -I tools/licences.py x86_64-unknown-linux-gnu >"$OUT/$L/THIRD-PARTY.txt"
cp target/windows/dm3DView.exe LICENSE "$OUT/$W/"
RUNTIME=/usr/share/doc/mingw-w64-common/copyright
[ -f "$RUNTIME" ] || RUNTIME=
python3 -I tools/licences.py x86_64-pc-windows-gnu $RUNTIME >"$OUT/$W/THIRD-PARTY.txt"

cd "$OUT"
about() {
    cat <<END
dm3DView $VERSION, a fast 3D model viewer by Marius Dalacu
https://github.com/mdalacu/dm3DView

$1

Left drag turns the model, the wheel zooms, right drag moves. X cuts it open, M measures,
I tells about it, D lays it on a face. H in the window shows all the others.

MIT licence, see LICENSE. The libraries inside have their own, see THIRD-PARTY.txt.
END
}
about "Start dm3DView, or run ./install.sh to have it in the menu and open 3D files with a double
click (it asks for your password, to copy the program to /usr/local/bin).
./install.sh --uninstall removes it again." >"$L/README.txt"
about "Start dm3DView.exe; there is nothing to install. It is not signed, so Windows may warn you the
first time: More info, then Run anyway. To open files with a double click, choose it once with
Open with." | sed 's/$/\r/' >"$W/README.txt"
tar --owner=0 --group=0 --sort=name -czf "$L.tar.gz" "$L"
zip -qr9 "$W.zip" "$W"
sha256sum "$L.tar.gz" "$W.zip" >SHA256SUMS
rm -r "$L" "$W"
cat SHA256SUMS
