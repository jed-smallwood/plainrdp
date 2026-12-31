//! Builds native/session.c, the C layer over libfreerdp that runs embedded
//! sessions (see src/rdp/helper.rs), and links FreeRDP: the system's, or the
//! slim one from tools/build-freerdp.sh if PLAINRDP_FREERDP_DIR is set.

use std::path::{Path, PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=native/session.c");
    println!("cargo:rerun-if-env-changed=PLAINRDP_FREERDP_DIR");

    match std::env::var_os("PLAINRDP_FREERDP_DIR").filter(|d| !d.is_empty()) {
        Some(dir) => slim(Path::new(&dir)),
        None => system(),
    }
}

fn compile_session(include_paths: &[PathBuf]) {
    cc::Build::new()
        .file("native/session.c")
        .includes(include_paths)
        .std("gnu11")
        .flag("-Wno-deprecated-declarations")
        .flag("-Wno-unused-parameter")
        .compile("prsession");
}

fn system() {
    let mut include_paths = Vec::new();
    let mut link_paths = Vec::new();
    let mut libs = Vec::new();
    for lib in ["freerdp-client3", "freerdp3", "winpr3"] {
        let found = pkg_config::Config::new()
            .atleast_version("3.0")
            .cargo_metadata(false)
            .probe(lib)
            .unwrap_or_else(|e| panic!("FreeRDP 3 not found ({lib}): {e}\nInstall it with `sudo apt install freerdp3-dev`."));
        include_paths.extend(found.include_paths);
        link_paths.extend(found.link_paths);
        libs.extend(found.libs);
    }

    compile_session(&include_paths);

    // GNU ld resolves symbols in order, so the libraries have to come after
    // prsession, which uses them.
    for path in link_paths {
        println!("cargo:rustc-link-search=native={}", path.display());
    }
    for lib in libs {
        println!("cargo:rustc-link-lib={lib}");
    }
}

/// Links the static libraries of tools/build-freerdp.sh, installed in `dir`.
fn slim(dir: &Path) {
    let lib = dir.join("lib");
    let archive = lib.join("libfreerdp3.a");
    assert!(archive.exists(), "No slim FreeRDP in {}. Build it with tools/build-freerdp.sh.", dir.display());
    println!("cargo:rerun-if-changed={}", archive.display());

    compile_session(&[dir.join("include/freerdp3"), dir.join("include/winpr3")]);

    println!("cargo:rustc-link-search=native={}", lib.display());
    println!("cargo:rustc-link-search=native={}", lib.join("freerdp3").display());
    // In the order GNU ld needs: each before the ones it uses.
    for name in ["freerdp-client3", "rdpsnd-common", "freerdp3", "winpr3"] {
        println!("cargo:rustc-link-lib=static={name}");
    }
    // What they use in turn, as chosen in tools/build-freerdp.sh.
    for name in ["pulse", "cups", "fuse3", "cairo", "opus", "ssl", "crypto", "z", "krb5", "k5crypto", "icui18n", "icuuc", "m"] {
        println!("cargo:rustc-link-lib={name}");
    }
}
