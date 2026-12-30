use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/ferrum.rc");
    println!("cargo:rerun-if-changed=assets/ferrum.ico");

    if !cfg!(windows) {
        return;
    }

    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let obj = out_dir.join("ferrum_icon.o");
    let rc_path = PathBuf::from("assets/ferrum.rc");

    let status = Command::new("windres")
        .arg("-I")
        .arg("assets")
        .arg("-O")
        .arg("coff")
        .arg(&rc_path)
        .arg(&obj)
        .status();

    match status {
        Ok(s) if s.success() => {
            println!("cargo:rustc-link-arg-bins={}", obj.display());
        }
        Ok(s) => {
            println!("cargo:warning=windres exited with status {}; EXE icon not embedded", s);
        }
        Err(e) => {
            println!("cargo:warning=windres not available ({}); EXE icon not embedded", e);
        }
    }
}
