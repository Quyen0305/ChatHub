use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=assets/chathub.ico");
    println!("cargo:rerun-if-changed=assets/chathub.rc");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let msvc = env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    let resource = out.join(if msvc { "chathub.res" } else { "chathub.o" });
    let result = Command::new("windres")
        .args(["-i", "assets/chathub.rc", "-O", if msvc { "res" } else { "coff" }, "-o"])
        .arg(&resource)
        .status()
        .expect("windres is required to embed the Windows icon");
    assert!(result.success(), "Windows icon compilation failed");
    println!("cargo:rustc-link-arg-bin=chat-hub={}", resource.display());
}
