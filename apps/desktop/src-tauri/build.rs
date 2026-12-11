fn main() {
    #[cfg(feature = "native-init-fixture")]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        native_fixture();
    }
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("android") {
        // Shared objects otherwise permit unresolved C++ imports and can build
        // successfully while failing at System.loadLibrary on the device.
        println!("cargo:rustc-link-arg=-Wl,--no-undefined");
    }
    tauri_build::build();
}

#[cfg(feature = "native-init-fixture")]
fn native_fixture() {
    // This archive and its native dependencies belong only to the opt-in fresh
    // fixture executable. Do not emit automatic package-wide link metadata.
    let native = pkg_config::Config::new()
        .cargo_metadata(false)
        .atleast_version("0.3.48")
        .probe("libpipewire-0.3")
        .expect("native-init fixture requires existing PipeWire dev headers");
    assert!(native.frameworks.is_empty(), "Linux fixture only");
    let mut compiler = cc::Build::new();
    compiler
        .cargo_metadata(false)
        .pic(true)
        .file("src/native/native-init.c")
        .include("src/native")
        .includes(&native.include_paths)
        .std("c11")
        .warnings(true)
        .extra_warnings(true)
        .warnings_into_errors(true)
        .flag("-fvisibility=hidden");
    for (name, value) in &native.defines {
        compiler.define(name, value.as_deref());
    }
    compiler.compile("lanvox_native_init");
    let archive = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap())
        .join("liblanvox_native_init.a");
    println!(
        "cargo:rustc-link-arg-bin=lanvox-fd-import-fixture={}",
        archive.display()
    );
    for path in native.link_paths {
        println!(
            "cargo:rustc-link-arg-bin=lanvox-fd-import-fixture=-L{}",
            path.display()
        );
    }
    for library in native.libs {
        println!("cargo:rustc-link-arg-bin=lanvox-fd-import-fixture=-l{library}");
    }
    for path in native.link_files {
        println!(
            "cargo:rustc-link-arg-bin=lanvox-fd-import-fixture={}",
            path.display()
        );
    }
    for flags in native.ld_args {
        println!(
            "cargo:rustc-link-arg-bin=lanvox-fd-import-fixture=-Wl,{}",
            flags.join(",")
        );
    }
    println!("cargo:rerun-if-changed=src/native/native-init.c");
    println!("cargo:rerun-if-changed=src/native/native-init.h");
}
