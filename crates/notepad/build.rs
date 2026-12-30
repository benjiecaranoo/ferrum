use std::path::PathBuf;
use std::process::Command;

fn main() {
    let assets = PathBuf::from("../../assets");
    let rc_path = assets.join("ferrum.rc");
    println!("cargo:rerun-if-changed={}", rc_path.display());
    println!("cargo:rerun-if-changed={}", assets.join("ferrum.ico").display());
    if !cfg!(windows) { return; }
    let obj = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("ferrum_icon.o");
    if let Ok(s) = Command::new("windres").arg("-I").arg(&assets).arg("-O").arg("coff").arg(&rc_path).arg(&obj).status() {
        if s.success() {
            println!("cargo:rustc-link-arg-bins={}", obj.display());
        }
    }
}
