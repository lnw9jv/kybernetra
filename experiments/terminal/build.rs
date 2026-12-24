use std::env;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=wrapper.h");
    println!("cargo:rerun-if-env-changed=GHOSTTY_VT_PREFIX");

    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let prefix = env::var_os("GHOSTTY_VT_PREFIX")
        .map(PathBuf::from)
        .unwrap_or_else(|| manifest.join("../../target/libghostty-vt/1.1.0"));
    let pkgconfig = prefix.join("lib/pkgconfig");
    assert!(
        pkgconfig.is_dir(),
        "libghostty-vt not found at {}; run experiments/terminal/scripts/build-libghostty-vt.sh first",
        prefix.display()
    );

    // SAFETY: build scripts are single-threaded.
    unsafe { env::set_var("PKG_CONFIG_PATH", &pkgconfig) };
    // pkg-config turns the .pc's full `libghostty-vt.a` path into `-lghostty-vt`,
    // which the linker resolves to the dylib beside it. Link a copy of the archive
    // from a directory that holds no dylib.
    let lib = pkg_config::Config::new()
        .statik(true)
        .cargo_metadata(false)
        .probe("libghostty-vt-static")
        .expect("pkg-config libghostty-vt-static");
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let archive = prefix.join("lib/libghostty-vt.a");
    println!("cargo:rerun-if-changed={}", archive.display());
    std::fs::copy(&archive, out_dir.join("libghostty-vt.a")).expect("copy libghostty-vt.a");
    println!("cargo:rustc-link-search=native={}", out_dir.display());
    println!("cargo:rustc-link-lib=static=ghostty-vt");

    let mut builder = bindgen::Builder::default()
        .header("wrapper.h")
        .rust_edition(bindgen::RustEdition::Edition2024)
        .allowlist_function("ghostty_.*")
        .allowlist_type("Ghostty.*")
        .allowlist_var("GHOSTTY_.*")
        .prepend_enum_name(false)
        .derive_default(true)
        // Header comments carry C @code examples that rustdoc would run as doctests.
        .generate_comments(false)
        .parse_callbacks(Box::new(bindgen::CargoCallbacks::new()));
    for dir in &lib.include_paths {
        builder = builder.clang_arg(format!("-I{}", dir.display()));
    }
    for (name, value) in &lib.defines {
        builder = builder.clang_arg(match value {
            Some(value) => format!("-D{name}={value}"),
            None => format!("-D{name}"),
        });
    }

    let out = out_dir.join("ghostty.rs");
    builder
        .generate()
        .expect("bindgen libghostty-vt")
        .write_to_file(out)
        .expect("write bindings");
}
