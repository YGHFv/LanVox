//! Standalone opt-in Linux helper; product capture remains disabled.
#[path = "../linux_fd_import.rs"]
mod linux_fd_import;
#[path = "../production_control_codec.rs"]
#[allow(dead_code)] // Shared parent/helper structural codec, no authority.
mod production_control_codec;
#[path = "../production_control_v2.rs"]
#[allow(dead_code)]
mod production_control_v2;
#[path = "../production_helper.rs"]
mod production_helper;
#[path = "../production_native.rs"]
mod production_native;
#[path = "../production_native_abi.rs"]
mod production_native_abi;
#[path = "../production_pixel_codec.rs"]
#[allow(dead_code)]
mod production_pixel_codec;
#[path = "../production_pixel_header.rs"]
mod production_pixel_header;
#[path = "../production_transport.rs"]
#[allow(dead_code)] // Same source also implements factory-owned parent channels.
mod production_transport;
fn hard_exit(code: libc::c_int) -> ! {
    // SAFETY: fresh standalone process. No C atexit/stdout/stderr flush may
    // pollute private sockets; parent retains actual wait/custody independently.
    unsafe { libc::_exit(code) }
}
fn main() {
    let started = std::time::Instant::now();
    // Never install a logger or default panic formatter on fd1/fd2.
    std::panic::set_hook(Box::new(|_| hard_exit(111)));
    let code = match production_helper::execute(started) {
        Ok(()) => 0,
        Err(_) => 112,
    };
    hard_exit(code)
}
