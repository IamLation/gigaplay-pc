use std::{env, fs, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=res");
    println!("cargo:rerun-if-env-changed=GIGAPLAY_VERSION");
    let windres = env::var("WINDRES").unwrap_or_else(|_| "x86_64-w64-mingw32-windres".into());
    let out = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let res = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR")).join("res");
    let bundle = env::var("CARGO_FEATURE_BUNDLE").is_ok();

    let version = match env::var("GIGAPLAY_VERSION") {
        Ok(version) => version,
        Err(_) if env::var("PROFILE").as_deref() == Ok("release") => panic!("a release build needs GIGAPLAY_VERSION, like 0.2.44"),
        Err(_) => "0.0.0-dev".into(),
    };
    println!("cargo:rustc-env=GIGAPLAY_VERSION={version}");
    let mut parts: Vec<u32> = version.split(|c: char| !c.is_ascii_digit()).filter_map(|p| p.parse().ok()).collect();
    parts.resize(4, 0);
    let comma = parts.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
    let (description, file) = if bundle { ("Gigaplay Setup", "GigaplaySetup.exe") } else { ("Gigaplay for PC", "gigaplay-pc.exe") };

    let manifest = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <assemblyIdentity type="win32" name="Gigaplay.PC" version="1.0.0.0"/>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security><requestedPrivileges><requestedExecutionLevel level="asInvoker" uiAccess="false"/></requestedPrivileges></security>
  </trustInfo>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application><supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/></application>
  </compatibility>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
      <longPathAware xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">true</longPathAware>
    </windowsSettings>
  </application>
</assembly>
"#;
    fs::write(out.join("gigaplay.manifest"), manifest).expect("write manifest");
    let icon = res.join("gigaplay.ico").display().to_string().replace('\\', "/");
    let manifest_path = out.join("gigaplay.manifest").display().to_string().replace('\\', "/");
    let rc = format!(
        r#"1 ICON "{icon}"
1 24 "{manifest_path}"
1 VERSIONINFO
FILEVERSION {comma}
PRODUCTVERSION {comma}
FILEOS 0x40004
FILETYPE 0x1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904b0"
    BEGIN
      VALUE "CompanyName", "Gigaplay"
      VALUE "FileDescription", "{description}"
      VALUE "FileVersion", "{version}"
      VALUE "InternalName", "{file}"
      VALUE "LegalCopyright", "Copyright (C) 2026 Lation Labs LLC. GPL-3.0-or-later."
      VALUE "OriginalFilename", "{file}"
      VALUE "ProductName", "Gigaplay for PC"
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
    let rc_path = out.join("gigaplay.rc");
    fs::write(&rc_path, rc).expect("write rc");
    let obj = out.join("gigaplay-res.o");
    match Command::new(&windres).arg("--input").arg(&rc_path).arg("--output-format=coff").arg("--output").arg(&obj).status() {
        Ok(status) if status.success() => {
            println!("cargo:rustc-link-arg-bins={}", obj.display());
        }
        Ok(status) => panic!("{windres} failed ({status}) on {}", rc_path.display()),
        Err(err) => println!("cargo:warning=no Windows resources ({windres}: {err}); the exe has no icon"),
    }
}
