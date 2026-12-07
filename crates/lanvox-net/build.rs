use std::{env, fs, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-env-changed=EASYTIER_WINDOWS_LIB_DIR");
    println!("cargo:rerun-if-env-changed=CARGO_HOME");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows")
        || env::var_os("CARGO_FEATURE_EASYTIER_CORE").is_none()
    {
        return;
    }

    // EasyTier 2.0.3 publishes Packet.lib/Packet.dll but emits the relative
    // link path `easytier/third_party`, which only works in its own workspace.
    // Resolve the original crate's files, without patching the Cargo registry
    // or requiring a system-wide Npcap/WinPcap install. Vendored/custom Cargo
    // sources can provide their third_party directory via this explicit override.
    let libraries = env::var_os("EASYTIER_WINDOWS_LIB_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            let home = env::var_os("CARGO_HOME").map(PathBuf::from).or_else(|| {
                env::var_os("USERPROFILE").or_else(|| env::var_os("HOME"))
                    .map(|p| PathBuf::from(p).join(".cargo"))
            })?;
            fs::read_dir(home.join("registry/src")).ok()?
                .filter_map(Result::ok)
                .map(|entry| entry.path().join("easytier-2.0.3/third_party"))
                .find(|p| p.join("Packet.lib").is_file() && p.join("Packet.dll").is_file())
        })
        .expect("EasyTier 2.0.3 Windows libraries not found; set EASYTIER_WINDOWS_LIB_DIR to its third_party directory");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    for name in ["Packet.lib", "Packet.dll"] {
        let source = libraries.join(name);
        println!("cargo:rerun-if-changed={}", source.display());
        fs::copy(&source, out.join(name)).expect("copy EasyTier Windows Packet library");
    }
    // Cargo adds native search directories under target/ to the runtime DLL
    // search path for tests/run. Packaged applications must also ship Packet.dll.
    // Wintun.dll is deliberately NOT copied: runtime no_tun never loads it.
    println!("cargo:rustc-link-search=native={}", out.display());
}
