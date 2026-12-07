//! Conservative, side-effect-free OS capability discovery.
//!
//! Capture backend names describe OS APIs eligible for later initialization,
//! not an active capture session. Driver DLL presence alone cannot prove that an
//! encoder can create a session, or that it supports a particular codec. Until
//! encoder initialization is implemented, encoder_backends and supported_codecs
//! therefore remain empty rather than advertising fictitious hardware support.

use serde::{Deserialize, Serialize};

use crate::{HardwareEncoderBackend, VideoCodec};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VideoCapabilities {
    pub os: String,
    pub capture_backends: Vec<String>,
    /// Verified usable encoders only; the foundation does not initialize any.
    pub encoder_backends: Vec<HardwareEncoderBackend>,
    /// Codecs verified with a usable encoder, not merely wire-format options.
    pub supported_codecs: Vec<VideoCodec>,
    /// Foundation capture policy ceiling, not a measured display refresh rate.
    /// Zero means no supported platform capture API was found.
    pub max_fps: u8,
    pub supports_wgc: bool,
    pub supports_process_loopback: bool,
}

impl Default for VideoCapabilities {
    fn default() -> Self {
        Self {
            os: std::env::consts::OS.to_owned(),
            capture_backends: Vec::new(),
            encoder_backends: Vec::new(),
            supported_codecs: Vec::new(),
            max_fps: 0,
            supports_wgc: false,
            supports_process_loopback: false,
        }
    }
}

/// Probes without loading encoder runtimes, starting media, or opening sockets.
/// Windows version checks use RtlGetVersion, so an application compatibility
/// manifest cannot cause modern Windows to be misreported as Windows 8.
pub fn probe_video_capabilities() -> VideoCapabilities {
    #[cfg(windows)]
    {
        windows::probe()
    }
    #[cfg(not(windows))]
    {
        VideoCapabilities::default()
    }
}

#[cfg(windows)]
mod windows {
    use super::VideoCapabilities;

    #[repr(C)]
    struct OsVersionInfoW {
        size: u32,
        major: u32,
        minor: u32,
        build: u32,
        platform_id: u32,
        service_pack: [u16; 128],
    }

    #[link(name = "ntdll")]
    extern "system" {
        fn RtlGetVersion(info: *mut OsVersionInfoW) -> i32;
    }

    pub(super) fn probe() -> VideoCapabilities {
        let mut version = OsVersionInfoW {
            size: std::mem::size_of::<OsVersionInfoW>() as u32,
            major: 0,
            minor: 0,
            build: 0,
            platform_id: 0,
            service_pack: [0; 128],
        };
        // SAFETY: OSVERSIONINFOW is repr(C), correctly sized, and fully writable
        // for this synchronous call. RtlGetVersion does not retain the pointer.
        if unsafe { RtlGetVersion(&mut version) } < 0 {
            return VideoCapabilities::default();
        }
        capabilities_for_version(version.major, version.minor, version.build)
    }

    fn capabilities_for_version(major: u32, minor: u32, build: u32) -> VideoCapabilities {
        // WGC exists since 1803, but HWND/HMONITOR interop needed by our native
        // source handles requires Windows 10 1903 (build 18362).
        let supports_wgc = major > 10 || (major == 10 && build >= 18_362);
        // ActivateAudioInterfaceAsync process-loopback support starts at 20348.
        let supports_process_loopback = major > 10 || (major == 10 && build >= 20_348);
        let supports_duplication = major > 6 || (major == 6 && minor >= 2);
        let mut capabilities = VideoCapabilities {
            supports_wgc,
            supports_process_loopback,
            ..VideoCapabilities::default()
        };
        if supports_wgc {
            capabilities.capture_backends.push("wgc".to_owned());
        }
        if supports_duplication {
            capabilities
                .capture_backends
                .push("dxgi-desktop-duplication".to_owned());
        }
        if !capabilities.capture_backends.is_empty() {
            capabilities.max_fps = 60;
        }
        capabilities
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn windows_feature_build_boundaries_are_conservative() {
            assert_eq!(std::mem::size_of::<OsVersionInfoW>(), 276);
            assert!(capabilities_for_version(6, 1, 7601)
                .capture_backends
                .is_empty());
            assert_eq!(
                capabilities_for_version(6, 2, 9200).capture_backends,
                ["dxgi-desktop-duplication"]
            );
            assert!(!capabilities_for_version(10, 0, 18_361).supports_wgc);
            assert!(capabilities_for_version(10, 0, 18_362).supports_wgc);
            assert!(!capabilities_for_version(10, 0, 20_347).supports_process_loopback);
            assert!(capabilities_for_version(10, 0, 20_348).supports_process_loopback);
            let future = capabilities_for_version(11, 0, 0);
            assert!(future.supports_wgc && future.supports_process_loopback);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_is_headless_safe_and_does_not_claim_unverified_encoders() {
        fn assert_serializable<T: Serialize + for<'de> Deserialize<'de>>() {}
        assert_serializable::<VideoCapabilities>();
        let capabilities = probe_video_capabilities();
        assert_eq!(capabilities.os, std::env::consts::OS);
        assert!(capabilities.encoder_backends.is_empty());
        assert!(capabilities.supported_codecs.is_empty());
        assert_eq!(
            capabilities.supports_wgc,
            capabilities
                .capture_backends
                .iter()
                .any(|name| name == "wgc")
        );
        if capabilities.capture_backends.is_empty() {
            assert_eq!(capabilities.max_fps, 0);
        } else {
            assert_eq!(capabilities.max_fps, 60);
        }
        #[cfg(not(windows))]
        assert_eq!(capabilities, VideoCapabilities::default());
    }
}
