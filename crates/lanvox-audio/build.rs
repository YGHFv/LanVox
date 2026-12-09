// Build only the pinned, reviewed SpeexDSP sources. Without aec-speex this
// script has no C compiler dependency, generated files or native link output.
fn main() {
    #[cfg(feature = "aec-speex")]
    build_speex();
}

#[cfg(feature = "aec-speex")]
fn build_speex() {
    use std::path::PathBuf;
    let vendor = PathBuf::from("vendor/speexdsp-1.2.1");
    let shim = PathBuf::from("src/aec_backend");
    let generated = PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo OUT_DIR"));
    let speex_include = generated.join("speex");
    std::fs::create_dir_all(&speex_include).expect("generate Speex type-header directory");
    std::fs::write(
        speex_include.join("speexdsp_config_types.h"),
        "#ifndef __SPEEX_TYPES_H__\n#define __SPEEX_TYPES_H__\n#include <stdint.h>\ntypedef int16_t spx_int16_t;\ntypedef uint16_t spx_uint16_t;\ntypedef int32_t spx_int32_t;\ntypedef uint32_t spx_uint32_t;\n#endif\n",
    )
    .expect("write Speex fixed-width type header");
    let mut build = cc::Build::new();
    build
        .include(&generated)
        // speexdsp_types.h uses a basename include, not speex/<name>.
        .include(&speex_include)
        .include(vendor.join("include"))
        .include(vendor.join("libspeexdsp"))
        .include(&shim)
        .define("FLOATING_POINT", "1")
        .define("USE_SMALLFT", "1")
        .define("EXPORT", "")
        .define("DISABLE_WARNINGS", "1")
        .define("DISABLE_NOTIFICATIONS", "1")
        .define("RELEASE", "1")
        // Explicit audit delta: project owned abort-on-OOM hooks, no source edit.
        .define("OS_SUPPORT_CUSTOM", "1")
        .file(shim.join("lanvox_aec_shim.c"))
        .file(shim.join("resampler/lanvox_resampler_shim.c"));
    for file in ["mdf.c", "fftwrap.c", "smallft.c", "resample.c"] {
        let source = vendor.join("libspeexdsp").join(file);
        println!("cargo:rerun-if-changed={}", source.display());
        build.file(source);
    }
    println!("cargo:rerun-if-changed={}", vendor.display());
    println!("cargo:rerun-if-changed={}", shim.display());
    // Never run a host compiler by hand; cc inherits the project target/NDK/CRT.
    if build.get_compiler().is_like_msvc() {
        build.flag("/std:c11").flag("/fp:precise");
    } else {
        build.flag("-std=c11").flag("-fno-fast-math").pic(true);
        println!("cargo:rustc-link-lib=m");
    }
    build.compile("lanvox_speexdsp");
}
