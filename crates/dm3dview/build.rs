//! Windows only: puts the icon, the version and the manifest into the .exe, with the resource
//! compiler of MinGW. Elsewhere there is nothing to do.

use std::path::Path;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let var = |n: &str| std::env::var(n).unwrap_or_default();
    if var("CARGO_CFG_TARGET_OS") != "windows" {
        return;
    }
    let from = Path::new(&var("CARGO_MANIFEST_DIR")).join("../../tools/windows");
    println!("cargo:rerun-if-changed={}", from.display());
    let out = var("OUT_DIR");
    let version = var("CARGO_PKG_VERSION");
    let numbers = format!(
        "{},{},{},0",
        var("CARGO_PKG_VERSION_MAJOR"),
        var("CARGO_PKG_VERSION_MINOR"),
        var("CARGO_PKG_VERSION_PATCH")
    );
    let rc = format!(
        r#"1 ICON "dm3dview.ico"
1 24 "dm3dview.manifest"
1 VERSIONINFO
FILEVERSION {numbers}
PRODUCTVERSION {numbers}
FILEOS 0x40004
FILETYPE 1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "CompanyName", "Marius Dalacu"
      VALUE "FileDescription", "dm3DView"
      VALUE "FileVersion", "{version}"
      VALUE "LegalCopyright", "Copyright (c) 2026 Marius Dalacu, MIT licence"
      VALUE "OriginalFilename", "dm3DView.exe"
      VALUE "ProductName", "dm3DView"
      VALUE "ProductVersion", "{version}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#
    );
    let (file, object) = (
        format!("{out}/dm3dview.rc"),
        format!("{out}/dm3dview.res.o"),
    );
    std::fs::write(&file, rc).expect("write the resource file");
    let done = ["x86_64-w64-mingw32-windres", "windres"]
        .iter()
        .any(|tool| {
            Command::new(tool)
                .arg("-I")
                .arg(&from)
                .args(["-O", "coff", "-i", &file, "-o", &object])
                .status()
                .is_ok_and(|s| s.success())
        });
    if done && var("CARGO_CFG_TARGET_ENV") == "gnu" {
        println!("cargo:rustc-link-arg-bins={object}");
    } else {
        println!("cargo:warning=no MinGW windres: the program will have no icon in Explorer");
    }
}
