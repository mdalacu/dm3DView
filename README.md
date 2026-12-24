<div align="center">

<img src="tools/dm3dview/dm3dview.svg" width="96" alt="">

# dm3DView

**A fast 3D model viewer for Linux and Windows**

Created by **Marius Dalacu**

</div>

dm3DView opens a 3D file and shows it at once, then helps you answer the questions that come before a print or a
purchase order: how large is it, how thick is that wall, what does it look like inside, will it print? It reads print
files, CAD parts and scans, and needs no project, no import and no account.

![A STEP flange cut in half: the cut is painted where it runs through the metal](docs/section.png)

## A closer look

<table>
<tr>
<td width="50%"><img src="docs/wall.png" alt="A hollow vase cut open, its wall measured: 2.13 mm"></td>
<td width="50%"><img src="docs/diameter.png" alt="Three points on the bore of a flange give its diameter: 22.00 mm"></td>
</tr>
<tr>
<td><b>Wall thickness.</b> Cut the model open and measure on the cut. The points snap to its rim.</td>
<td><b>Hole diameters.</b> Click three points on a rim. Corners are caught for you.</td>
</tr>
<tr>
<td><img src="docs/holes.png" alt="A damaged vase with its hole outlined in red and the information panel open"></td>
<td>

**Ready to print?** The information panel gives size, volume and weight in filament, and says whether the model is
closed. Holes are outlined in red on the model, and one button fills them.

**STEP as CAD shows it.** Colours, crisp edges, and every part of an assembly in its place.

</td>
</tr>
</table>

## What it opens

| Format | What you see |
|---|---|
| **STEP** | solids and surfaces, colours, assemblies, units, the edges of the part |
| **3MF** | projects from Bambu Studio, OrcaSlicer and PrusaSlicer with filament colours and painted triangles; textures |
| **STL** | binary and text, with face colours |
| **OBJ, PLY** | materials, textures, vertex and face colours |
| **glTF, GLB** | textures and transparency, also with Draco or meshopt compression |
| **FBX, AMF, OFF** | meshes with their colours |
| **PLY, XYZ, PTS, ASC** | point clouds |

IGES, DWG and animations are not supported.

## Install

Download it from [Releases](https://github.com/mdalacu/dm3DView/releases/latest). It needs a 64-bit PC with a graphics
driver for Vulkan, OpenGL or DirectX 12.

**Windows 10 and 11:** unpack the `.zip` and start `dm3DView.exe`; there is nothing to install. The program is not signed,
so Windows may warn you the first time: *More info*, then *Run anyway*. To open files with a double click, choose it once
with *Open with*.

**Linux** (glibc 2.17 or newer): unpack the `.tar.gz` and start `dm3DView`, or run `./install.sh`, which copies it to
`/usr/local/bin` (it asks for your password for that) and makes it the program that opens 3D files.
`./install.sh --uninstall` removes it again. The Open button uses `kdialog` or `zenity`; dropping a file on the window
works without them.

### Build it yourself

You need Linux, [Rust](https://rustup.rs) 1.95 or newer and a C and C++ compiler (`sudo apt install build-essential` on
Debian and Ubuntu).

```bash
git clone https://github.com/mdalacu/dm3DView.git
cd dm3DView
tools/install.sh
```

The script builds the program and installs it as above. `tools/build-windows.sh` builds the one for Windows.

To try it first, without installing anything:

```bash
cargo run --release -- examples/flange.step
```

## Mouse and keys

| | |
|---|---|
| Left drag, wheel, right drag | turn, zoom to the mouse, move |
| `X` | section: cut the model open |
| `M` | measure |
| `I` | information and repair |
| `D`, `Ctrl+S` | lay the model on a face you click, save it so as STL |
| `←` `→` | previous and next model in the folder |
| `H` | all the others |

If your hands are used to a CAD program, `--nav onshape`, `fusion`, `solidworks` or `blender` makes the mouse work as it
does there. A file that changes on disk is read again by itself and the view stays, which is handy next to CAD.

`dm3DView --check FILE...` opens files without a window and prints a line about each: triangles, size, volume, open edges
and time. `dm3DView --help` lists all options.

## About

dm3DView is written in Rust and draws with [wgpu](https://wgpu.rs) and [egui](https://github.com/emilk/egui). Its STEP
reader is its own: each edge is turned into points once and shared by the faces on both sides, so a closed solid gives a
closed mesh.

It is developed on Linux and also tried on Windows by a script. Found a file it does not open well? Please
[open an issue](https://github.com/mdalacu/dm3DView/issues) and attach the file if you may share it.

Copyright © 2026 Marius Dalacu, released under the [MIT licence](LICENSE).
