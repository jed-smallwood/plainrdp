//! Builds native/session.c, the C layer over libfreerdp that runs embedded
//! sessions (see src/rdp/helper.rs).

fn main() {
    println!("cargo:rerun-if-changed=native/session.c");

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

    cc::Build::new()
        .file("native/session.c")
        .includes(&include_paths)
        .std("gnu11")
        .flag("-Wno-deprecated-declarations")
        .flag("-Wno-unused-parameter")
        .compile("prsession");

    // GNU ld resolves symbols in order, so the libraries have to come after
    // prsession, which uses them.
    for path in link_paths {
        println!("cargo:rustc-link-search=native={}", path.display());
    }
    for lib in libs {
        println!("cargo:rustc-link-lib={lib}");
    }
}
