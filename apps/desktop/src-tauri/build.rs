fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("android") {
        // Shared objects otherwise permit unresolved C++ imports and can build
        // successfully while failing at System.loadLibrary on the device.
        println!("cargo:rustc-link-arg=-Wl,--no-undefined");
    }
    tauri_build::build();
}
