//! Embeds the application manifest (PerMonitorV2 DPI awareness, asInvoker, long paths, Common
//! Controls 6) and the generated app icon into KeyMate.exe.

include!("src/icon.rs");

fn main() {
    println!("cargo:rerun-if-changed=src/icon.rs");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=KEYMATE_UIACCESS");
    // The CI run number: the updater compares builds by it (0 for a local build).
    println!("cargo:rerun-if-env-changed=KEYMATE_BUILD");
    if let Ok(b) = std::env::var("KEYMATE_BUILD") {
        if !b.is_empty() && b.bytes().all(|c| c.is_ascii_digit()) {
            println!("cargo:rustc-env=KEYMATE_BUILD={b}");
        }
    }
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let ico = out.join("keymate.ico");
    std::fs::write(&ico, ico_bytes(&[16, 20, 24, 32, 40, 48, 64, 256])).expect("write icon");
    let manifest = out.join("keymate.manifest");
    let uiaccess = std::env::var("KEYMATE_UIACCESS").as_deref() == Ok("1");
    let manifest_text = if uiaccess {
        MANIFEST.replace("uiAccess=\"false\"", "uiAccess=\"true\"")
    } else {
        MANIFEST.to_owned()
    };
    std::fs::write(&manifest, manifest_text).expect("write manifest");
    let rc = out.join("keymate.rc");
    let esc = |p: &std::path::Path| p.display().to_string().replace('\\', "\\\\");
    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".into());
    let nums: Vec<u32> = version
        .split(['.', '-'])
        .take(3)
        .map(|p| p.parse().unwrap_or(0))
        .collect();
    let (a, b, c) = (
        nums.first().copied().unwrap_or(0),
        nums.get(1).copied().unwrap_or(0),
        nums.get(2).copied().unwrap_or(0),
    );
    std::fs::write(
        &rc,
        format!(
            "1 ICON \"{ico}\"\n1 24 \"{man}\"\n1 VERSIONINFO\nFILEVERSION {a},{b},{c},0\nPRODUCTVERSION {a},{b},{c},0\nBEGIN\n BLOCK \"StringFileInfo\"\n BEGIN\n  BLOCK \"040904B0\"\n  BEGIN\n   VALUE \"CompanyName\", \"KeyMate\\0\"\n   VALUE \"FileDescription\", \"KeyMate\\0\"\n   VALUE \"FileVersion\", \"{version}\\0\"\n   VALUE \"ProductName\", \"KeyMate\\0\"\n   VALUE \"ProductVersion\", \"{version}\\0\"\n   VALUE \"OriginalFilename\", \"KeyMate.exe\\0\"\n  END\n END\n BLOCK \"VarFileInfo\"\n BEGIN\n  VALUE \"Translation\", 0x409, 1200\n END\nEND\n",
            ico = esc(&ico),
            man = esc(&manifest)
        ),
    )
    .expect("write rc");
    embed_resource::compile(&rc, embed_resource::NONE)
        .manifest_required()
        .expect("embed resources");
}

const MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <assemblyIdentity version="1.0.0.0" name="KeyMate.App"/>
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
  <dependency>
    <dependentAssembly>
      <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/>
    </dependentAssembly>
  </dependency>
</assembly>
"#;
