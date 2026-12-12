fn main() {
    #[cfg(feature = "native-capture-helper")]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        compile_fixture(
            "lanvox_native_capture",
            "lanvox-linux-capture-helper",
            "src/native/native-capture.c",
            "src/native/native-capture.h",
        );
    }
    #[cfg(feature = "native-init-fixture")]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        native_fixture();
        #[cfg(feature = "native-source-fixture")]
        compile_fixture(
            "lanvox_fixture_server",
            "lanvox-native-source-fixture",
            "src/native/fixture-server.c",
            "src/native/fixture-server.h",
        );
    }
    #[cfg(feature = "native-source-fixture")]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        println!("cargo:rerun-if-changed=src/native/production-node-identity.h");
        compile_fixture(
            "lanvox_noarm_capture",
            "lanvox-production-noarm-qualification",
            "src/native/native-capture.c",
            "src/native/native-capture.h",
        );
        compile_fixture(
            "lanvox_production_provider",
            "lanvox-production-source-qualification",
            "src/native/production-provider.c",
            "src/native/production-provider.h",
        );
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
    // The shared diagnostic C translation unit includes this source in both
    // old initialization and new stream feature builds.
    println!("cargo:rerun-if-changed=src/native/native-stream.inc");
    compile_fixture(
        "lanvox_native_init",
        "lanvox-fd-import-fixture",
        "src/native/native-init.c",
        "src/native/native-init.h",
    );
}

#[cfg(any(feature = "native-init-fixture", feature = "native-capture-helper"))]
fn compile_fixture(name: &str, binary: &str, source: &str, header: &str) {
    // Each archive and its native dependencies belong only to the named opt-in
    // helper/fixture binary. Do not emit package-wide native link metadata.
    let native = pkg_config::Config::new()
        .cargo_metadata(false)
        .atleast_version("0.3.48")
        .probe("libpipewire-0.3")
        .expect("Linux native helper requires PipeWire >=0.3.48 development files");
    assert!(native.frameworks.is_empty(), "Linux native binary only");
    let mut compiler = cc::Build::new();
    compiler
        .cargo_metadata(false)
        .pic(true)
        .file(source)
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
    compiler.compile(name);
    let archive =
        std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join(format!("lib{name}.a"));
    println!("cargo:rustc-link-arg-bin={binary}={}", archive.display());
    for path in native.link_paths {
        println!("cargo:rustc-link-arg-bin={binary}=-L{}", path.display());
    }
    for library in native.libs {
        println!("cargo:rustc-link-arg-bin={binary}=-l{library}");
    }
    for path in native.link_files {
        println!("cargo:rustc-link-arg-bin={binary}={}", path.display());
    }
    for flags in native.ld_args {
        println!("cargo:rustc-link-arg-bin={binary}=-Wl,{}", flags.join(","));
    }
    println!("cargo:rerun-if-changed={source}");
    println!("cargo:rerun-if-changed={header}");
}
