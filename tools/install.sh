#!/usr/bin/env bash
# Builds dm3DView (or takes the one beside this script, in a downloaded package), installs it as
# /usr/local/bin/dm3DView (asks for the sudo password once)
# and makes it the program that opens 3D files (OBJ, PLY, STL, 3MF, GLB/glTF, OFF, STEP, FBX, AMF, XYZ) for
# the current user: menu entry, icon, file types, default application.
#
#   ./install.sh             build, install, associate
#   ./install.sh --uninstall remove it all again
#
# Run it as your own user, not with sudo: the build, the menu entry and the file associations
# belong to you; only the copy into /usr/local/bin uses sudo. If started with sudo anyway, it
# restarts itself as the user who called sudo.
set -euo pipefail
if [ "$(id -u)" = 0 ] && [ -n "${SUDO_USER:-}" ] && [ "$SUDO_USER" != root ]; then
    echo "Running as $SUDO_USER, not root (sudo is used only to copy into $(dirname "${BIN:-/usr/local/bin/x}"))."
    exec sudo -u "$SUDO_USER" -H "$(realpath "$0")" "$@"
fi
cd "$(dirname "$0")"
BIN=${BIN:-/usr/local/bin/dm3DView}
DATA=${XDG_DATA_HOME:-$HOME/.local/share}
TYPES="model/obj model/stl model/x-ply model/3mf model/gltf-binary model/gltf+json model/x-off model/step model/x-fbx model/x-amf model/x-point-cloud"

sudo_if_needed() {
    if [ -w "$(dirname "$BIN")" ]; then "$@"; else sudo "$@"; fi
}

if [ "${1:-}" = "--uninstall" ]; then
    sudo_if_needed rm -f "$BIN"
    rm -f "$DATA/applications/dm3dview.desktop" "$DATA/mime/packages/dm3dview.xml" \
        "$DATA/icons/hicolor/scalable/apps/dm3dview.svg"
    update-mime-database "$DATA/mime" || true
    update-desktop-database "$DATA/applications" 2>/dev/null || true
    kbuildsycoca6 2>/dev/null || true
    echo "dm3DView has been uninstalled."
    exit 0
fi

if [ -f dm3DView ]; then
    PROGRAM=dm3DView
else
    # rustup puts cargo here; a non-login shell may not have it on PATH.
    PATH="$HOME/.cargo/bin:$PATH"
    command -v cargo >/dev/null || { echo "cargo not found (install Rust with rustup)." >&2; exit 1; }
    (cd .. && cargo build --profile dist -p dm3dview)
    PROGRAM=../target/dist/dm3DView
fi
sudo_if_needed install -m 755 "$PROGRAM" "$BIN"

mkdir -p "$DATA/applications" "$DATA/mime/packages" "$DATA/icons/hicolor/scalable/apps"
install -m 644 dm3dview/dm3dview.svg "$DATA/icons/hicolor/scalable/apps/dm3dview.svg"
install -m 644 dm3dview/dm3dview-mime.xml "$DATA/mime/packages/dm3dview.xml"
sed "s|@BIN@|$BIN|" dm3dview/dm3dview.desktop > "$DATA/applications/dm3dview.desktop"
update-mime-database "$DATA/mime"
update-desktop-database "$DATA/applications" 2>/dev/null || true
for t in $TYPES; do
    xdg-mime default dm3dview.desktop "$t" 2>/dev/null
done
# KDE (Dolphin) reads its own cache of applications and types.
kbuildsycoca6 2>/dev/null || kbuildsycoca5 2>/dev/null || true
echo "Done: $BIN; double-clicking a 3D file now opens it in dm3DView."
