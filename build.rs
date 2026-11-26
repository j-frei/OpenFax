use std::{
    env,
    path::{Path, PathBuf},
    process::Command,
};

fn main() {
    if env::var_os("CARGO_FEATURE_STATIC_SPANDSP").is_none() {
        return;
    }
    println!("cargo:rerun-if-env-changed=OPENFAX_SPANDSP_LIB_DIR");
    println!("cargo:rerun-if-env-changed=OPENFAX_TIFF_LIB_DIR");
    println!("cargo:rerun-if-changed=scripts/build-spandsp.sh");

    let windows = env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows");
    let native_linux = env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux")
        && env::var_os("HOST") == env::var_os("TARGET");
    let mingw = env::var("TARGET").as_deref() == Ok("x86_64-pc-windows-gnu");
    let built_for = if native_linux {
        Some("native")
    } else if mingw {
        Some("x86_64-w64-mingw32")
    } else {
        None
    };
    let root =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("Cargo sets its manifest path"));
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo sets OUT_DIR"));
    let cache = root.join("target/native");
    let libraries = env::var_os("OPENFAX_SPANDSP_LIB_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let target = built_for.expect(
                "this target needs OPENFAX_SPANDSP_LIB_DIR pointing to target-native static archives",
            );
            let cached = library_dir(&cache, target);
            if cached.join("libspandsp.a").is_file() && cached.join("libtiff.a").is_file() {
                cached
            } else {
                build_offline(&root, &cache, &out_dir, target)
            }
        });
    let tiff = env::var_os("OPENFAX_TIFF_LIB_DIR").map_or_else(|| libraries.clone(), PathBuf::from);
    for (directory, library) in [(&libraries, "spandsp"), (&tiff, "tiff")] {
        let archive = directory.join(format!("lib{library}.a"));
        assert!(
            archive.is_file(),
            "missing static archive {}",
            archive.display()
        );
        if !archive.starts_with(&out_dir) {
            println!("cargo:rerun-if-changed={}", archive.display());
        }
        println!("cargo:rustc-link-search=native={}", directory.display());
        println!("cargo:rustc-link-lib=static={library}");
    }
    if windows {
        println!("cargo:rustc-link-lib=ws2_32");
    } else {
        println!("cargo:rustc-link-lib=m");
    }
}

fn library_dir(root: &Path, target: &str) -> PathBuf {
    root.join(format!("build-static-{target}/src/.libs"))
}

fn native_bash() -> PathBuf {
    if let Some(path) = env::var_os("OPENFAX_NATIVE_BASH").map(PathBuf::from) {
        assert!(
            path.is_absolute(),
            "OPENFAX_NATIVE_BASH must be an absolute path"
        );
        return path;
    }
    if !cfg!(windows) {
        return PathBuf::from("bash");
    }

    // An unqualified `bash` can resolve to the System32 WSL launcher.
    println!("cargo:rerun-if-env-changed=PATH");
    env::var_os("PATH")
        .iter()
        .flat_map(env::split_paths)
        .filter(|directory| directory.is_absolute() && directory.join("msys-2.0.dll").is_file())
        .map(|directory| directory.join("bash.exe"))
        .find(|path| path.is_file())
        .expect("MSYS2 Bash is required. Run Cargo from MSYS2 MINGW64 or set OPENFAX_NATIVE_BASH")
}

fn build_offline(root: &Path, cache: &Path, out_dir: &Path, target: &str) -> PathBuf {
    for name in ["spandsp_0.0.6+dfsg.orig.tar.xz", "tiff-4.7.2.tar.xz"] {
        let source = cache.join(name);
        println!("cargo:rerun-if-changed={}", source.display());
        assert!(
            source.is_file(),
            "missing {}. From the repository root run bash scripts/build-spandsp.sh --fetch-only target/native",
            source.display()
        );
    }
    for variable in [
        "CC",
        "CC_FOR_BUILD",
        "CXX",
        "CFLAGS",
        "CPPFLAGS",
        "LDFLAGS",
        "OPENFAX_NATIVE_BASH",
        "OPENFAX_BUILD_JOBS",
    ] {
        println!("cargo:rerun-if-env-changed={variable}");
    }

    let output = out_dir.join("native");
    // Forward slashes let MSYS2 Bash handle native Windows paths.
    let bash_path = |path: &Path| {
        path.display()
            .to_string()
            .replace(std::path::MAIN_SEPARATOR, "/")
    };
    let bash = native_bash();
    let mut build = Command::new(&bash);
    build
        .current_dir(root)
        .arg("scripts/build-spandsp.sh")
        .arg(bash_path(&output))
        .env("OPENFAX_NATIVE_SOURCE_DIR", bash_path(cache))
        .env("OPENFAX_NATIVE_OFFLINE", "1");
    if target != "native" {
        build.arg(target);
    }
    let status = build
        .status()
        .unwrap_or_else(|error| panic!("could not launch {}: {error}", bash.display()));
    assert!(
        status.success(),
        "static fax library build failed with {status}"
    );
    library_dir(&output, target)
}
