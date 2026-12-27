// The hook DLL is mapped into every GUI process of the same bitness, so it must not depend on
// vcruntime140.dll (not present in every process directory / sandbox). Link the VC runtime statically
// and keep the universal CRT dynamic (part of Windows 10+). Same technique as the `static_vcruntime` crate.
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let target = std::env::var("TARGET").unwrap_or_default();
    if !target.contains("msvc") {
        return;
    }
    println!("cargo:rerun-if-changed=src/fault_guard.c");
    cc::Build::new()
        .file("src/fault_guard.c")
        .compile("keymate_fault_guard");
    for lib in [
        "libvcruntimed.lib",
        "vcruntime.lib",
        "vcruntimed.lib",
        "libcmtd.lib",
        "msvcrt.lib",
        "msvcrtd.lib",
        "libucrt.lib",
        "libucrtd.lib",
    ] {
        println!("cargo:rustc-cdylib-link-arg=/NODEFAULTLIB:{lib}");
    }
    for lib in ["libvcruntime.lib", "libcmt.lib", "ucrt.lib"] {
        println!("cargo:rustc-cdylib-link-arg=/DEFAULTLIB:{lib}");
    }
    // One instance of the hook state shared by every process that maps the DLL (like `#pragma data_seg`).
    println!("cargo:rustc-cdylib-link-arg=/SECTION:.kmshr,RWS");
}
