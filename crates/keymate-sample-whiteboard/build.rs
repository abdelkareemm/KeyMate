//! Embeds a version resource + asInvoker manifest and links the VC runtime statically
//! (the installer ships no VC redistributable; same technique as keymate-hook32host).

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    if std::env::var("TARGET").unwrap_or_default().contains("msvc") {
        for lib in [
            "msvcrt.lib",
            "msvcrtd.lib",
            "vcruntime.lib",
            "vcruntimed.lib",
            "libvcruntimed.lib",
            "libcmtd.lib",
            "ucrtd.lib",
            "libucrt.lib",
            "libucrtd.lib",
        ] {
            println!("cargo:rustc-link-arg-bins=/NODEFAULTLIB:{lib}");
        }
        for lib in ["libvcruntime.lib", "libcmt.lib", "ucrt.lib"] {
            println!("cargo:rustc-link-arg-bins=/DEFAULTLIB:{lib}");
        }
    }
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let manifest = out.join("app.manifest");
    std::fs::write(&manifest, MANIFEST).expect("write manifest");
    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".into());
    let n: Vec<u32> = version
        .split(['.', '-'])
        .take(3)
        .map(|p| p.parse().unwrap_or(0))
        .collect();
    let v = |i: usize| n.get(i).copied().unwrap_or(0);
    let rc = out.join("version.rc");
    std::fs::write(
        &rc,
        format!(
            "1 24 \"{man}\"\n1 VERSIONINFO\nFILEVERSION {a},{b},{c},0\nPRODUCTVERSION {a},{b},{c},0\nBEGIN\n BLOCK \"StringFileInfo\"\n BEGIN\n  BLOCK \"040904B0\"\n  BEGIN\n   VALUE \"CompanyName\", \"KeyMate\\0\"\n   VALUE \"FileDescription\", \"{desc}\\0\"\n   VALUE \"FileVersion\", \"{version}\\0\"\n   VALUE \"ProductName\", \"KeyMate\\0\"\n   VALUE \"ProductVersion\", \"{version}\\0\"\n   VALUE \"OriginalFilename\", \"{file}\\0\"\n  END\n END\n BLOCK \"VarFileInfo\"\n BEGIN\n  VALUE \"Translation\", 0x409, 1200\n END\nEND\n",
            man = manifest.display().to_string().replace('\\', "\\\\"),
            a = v(0),
            b = v(1),
            c = v(2),
            desc = DESCRIPTION,
            file = FILE_NAME,
        ),
    )
    .expect("write rc");
    embed_resource::compile(&rc, embed_resource::NONE)
        .manifest_required()
        .expect("embed resources");
}

const MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security><requestedPrivileges><requestedExecutionLevel level="asInvoker" uiAccess="false"/></requestedPrivileges></security>
  </trustInfo>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application><supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/></application>
  </compatibility>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
      <longPathAware xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">true</longPathAware>
    </windowsSettings>
  </application>
</assembly>
"#;
const DESCRIPTION: &str = "KeyMate Whiteboard sample";
const FILE_NAME: &str = "KeyMate.Sample.Whiteboard.exe";
