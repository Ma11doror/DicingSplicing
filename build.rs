//! The editor's icon goes into dicing_splicing.exe: the file manager shows it for the program and for
//! project files. `assets/icon.res` is a Windows resource made from `assets/emblem.svg` by
//! `scripts/make_icon.py`; the MSVC linker takes it as it is, so the build needs nothing else.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/icon.res");
    let windows = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows");
    let msvc = std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    if windows && msvc {
        let folder = std::env::var("CARGO_MANIFEST_DIR").expect("cargo says where the package is");
        let resource = std::path::Path::new(&folder).join("assets").join("icon.res");
        println!("cargo:rustc-link-arg-bin=dicing_splicing={}", resource.display());
    }
}
