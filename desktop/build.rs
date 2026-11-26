use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if env::var("TARGET").as_deref() != Ok("x86_64-pc-windows-gnu") {
        return;
    }

    println!("cargo:rerun-if-changed=assets/openfax.ico");
    println!("cargo:rerun-if-changed=assets/openfax.rc");
    println!("cargo:rerun-if-env-changed=WINDRES");
    let output = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo sets OUT_DIR"));
    let resource = output.join("openfax-icon.o");
    let default_windres = if cfg!(windows) {
        "windres.exe"
    } else {
        "x86_64-w64-mingw32-windres"
    };
    let windres = env::var_os("WINDRES").unwrap_or_else(|| default_windres.into());
    let status = Command::new(&windres)
        .current_dir("assets")
        .args([
            "--target=pe-x86-64",
            "-J",
            "rc",
            "-O",
            "coff",
            "-i",
            "openfax.rc",
            "-o",
        ])
        .arg(&resource)
        .status()
        .unwrap_or_else(|error| panic!("could not run {}: {error}", windres.to_string_lossy()));
    assert!(
        status.success(),
        "Windows icon resource build failed: {status}"
    );
    println!(
        "cargo:rustc-link-arg-bin=OpenFax-Desktop={}",
        resource.display()
    );
}
