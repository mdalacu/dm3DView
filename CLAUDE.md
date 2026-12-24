# dm3DView

Fast 3D model viewer for Linux, also built for Windows: Rust, eframe/egui, wgpu. Public repository, MIT.

## Layout

- `crates/dm3dview` (binary `dm3DView`)
  - `main.rs`: camera, picking, measuring, drawing a frame, command line; `ui.rs`: tool bar, menus, strips, start page,
    axes, help; `theme.rs`: colours and widgets; `prefs.rs`: recent files and choices (`~/.config/dm3dview/state.json`,
    not used with `--screenshot`).
  - `gpu.rs`: the renderer and its shaders; `model.rs`: the mesh every loader produces (millimetres), welding, ray casts.
  - `info.rs`, `analysis.rs`, `repair.rs`: information panel, measurements and topology, mesh repair.
  - `sys.rs`: all that differs between Linux and Windows (folders, file dialog, local time, console); `build.rs`: icon and
    version of the .exe.
  - `load/`: one file per format. `gltf_pack.rs` unpacks meshopt and Draco; `step/` is our own STEP reader (`parse`
    entities, `curve`, `surface`, `face` triangulation, `mod` assemblies, colours, units).
- `crates/view-nav`: mouse styles of CAD programs. Ferret Studio, a separate program, uses this crate from this repository
  at a fixed commit and shares its preference file (`~/.config/ferret-studio/prefs.json`): keep its API and format stable.
- `tools/build-windows.sh`: builds `target/windows/dm3DView.exe` on Linux with MinGW, one file without other libraries; its
  icon is in `tools/windows/`, made from `tools/dm3dview/dm3dview.svg`.
- `tools/build-linux.sh`: builds `target/linux/dm3DView` for other people's computers, linked with glibc 2.17 (in
  `.sysroot/`) and refused if it asks for a newer one. A plain build runs only on systems as new as the one it was made on.
- `tools/release.sh`: both of these as packages with the licences of all libraries, in `target/packages/`.
- `tools/install.sh`: builds (or takes the program beside it, in a package), installs to /usr/local/bin, registers the file types (`tools/dm3dview/`).

## Decisions that are easy to undo by mistake

- STEP: every edge becomes points once and both its faces use them, so solids come out closed. Never add a point on a rim.
  Inside and outside are told by counting the rims crossed, not by arithmetic: slivers along a rim come out right only so.
  Rims that cross when drawn as straight pieces are drawn finer (`draw` in `mod.rs`).
- Analysis welds point by point first, and only if the mesh is not closed at 10 µm (less for tiny models): otherwise fine
  triangles become false defects.
- Repair turns a body that faces inwards only if it is not the wall of a hollow in another body.
- The section is painted by counting faces in the stencil buffer (backs up, fronts down). Painting the back of every
  face instead covers the outside of the model.
- Drawing happens only when something changed; at rest the program uses no CPU. Keep it so.
- Loaders must survive broken files: cap what a header promises, no panics, a clear message, a note for what is left out.

## Working

- Before a commit: `cargo fmt`, `cargo clippy --all-targets -- -D warnings`, `cargo test --workspace`.
- Every text in the program is in English and in plain words. Keep the window simple: a new feature goes into a menu or
  a strip of its tool, with its key in the help, not onto the bar.
- Loader changes: `dm3DView --check FILE...` prints a line per file (time, triangles, size, volume, open edges, notes)
  without a window. Compare its output before and after on as many real files as there are; a pair of STEP and STL of the
  same part must agree in volume.
- To see the window without a screen: Xvfb and lavapipe (`VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.json`,
  `WAYLAND_DISPLAY` unset), `XDG_CONFIG_HOME` in a scratch folder, `ffmpeg -f x11grab` for pictures, XTest for clicks
  and keys. `--screenshot OUT.png`, `--section Y,0.5`, `--lay X,Y --save-stl`, `--repair`, `--info`, `--stats` work without input.
- Pictures and example files are made by us (`examples/flange.step`), never somebody's model or scan.
