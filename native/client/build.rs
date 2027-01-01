//! Embed Reality Marble’s idle Agents mark in the Windows client for Explorer.
use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=src/nightwire.rc");
    println!("cargo:rerun-if-changed=src/nightwire.ico");
    println!("cargo:rerun-if-env-changed=RC");
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        return;
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("nightwire.res");
    // Cargo also runs outside a Visual Studio developer shell.
    let rc = env::var_os("RC")
        .map(PathBuf::from)
        .or_else(|| {
            let bin = PathBuf::from(env::var_os("ProgramFiles(x86)")?).join(r"Windows Kits\10\bin");
            std::fs::read_dir(bin)
                .ok()?
                .flatten()
                .map(|d| d.path().join(r"x64\rc.exe"))
                .filter(|p| p.is_file())
                .max()
        })
        .unwrap_or_else(|| "rc.exe".into());
    let status = Command::new(rc)
        .args(["/nologo", "/fo"])
        .arg(&out)
        .arg("src/nightwire.rc")
        .status()
        .expect("Windows SDK resource compiler required (set RC to rc.exe)");
    assert!(
        status.success(),
        "Could not compile the Nightwire application icon"
    );
    println!(
        "cargo:rustc-link-arg-bin=nightwire-client={}",
        out.display()
    );
}
