//! Best-effort source discovery. Enumeration never starts a capture session and
//! returns an empty list on unsupported platforms or inaccessible desktops.

use serde::{Deserialize, Serialize};

use crate::CaptureSource;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CaptureSourceKind {
    Window,
    Monitor,
    /// Only instantiated for a native, consented Android projection operation.
    AndroidProjection,
    /// Only instantiated by the original Linux portal operation coordinator.
    LinuxPortal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureSourceDescriptor {
    /// Windows use `window:<HWND>`; monitors use `monitor:<display device name>`.
    /// Window handles may be reused: revalidate a source when capture starts.
    pub id: String,
    pub kind: CaptureSourceKind,
    pub title: String,
    pub width: u32,
    pub height: u32,
    pub is_primary: bool,
    pub source: CaptureSource,
}

/// Enumerates titled, visible top-level windows and attached desktop monitors.
/// Sizes are the desktop's current coordinate units (DPI virtualization can apply
/// to window bounds). Hot-plugged/destroyed sources can disappear during the
/// snapshot; capture backends must revalidate handles and monitor topology.
pub fn list_capture_sources() -> Vec<CaptureSourceDescriptor> {
    #[cfg(windows)]
    {
        windows::list_sources()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// Resolve DXGI identities using the same mapping as discovery, including
/// negative desktop origins. Re-resolved for every capture after topology changes.
#[cfg(windows)]
pub(crate) fn monitor_capture_bounds(
    adapter_index: u32,
    output_index: u32,
) -> Option<(i32, i32, u32, u32)> {
    windows::monitor_bounds(adapter_index, output_index)
}

#[cfg(windows)]
mod windows {
    use std::ffi::c_void;
    use std::panic::{catch_unwind, AssertUnwindSafe};
    use std::ptr::{self, NonNull};

    use super::{CaptureSource, CaptureSourceDescriptor, CaptureSourceKind};

    type Hwnd = *mut c_void;
    type Hmonitor = *mut c_void;

    #[repr(C)]
    #[derive(Default)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    impl Rect {
        fn dimensions(&self) -> Option<(u32, u32)> {
            let width = u32::try_from(i64::from(self.right) - i64::from(self.left)).ok()?;
            let height = u32::try_from(i64::from(self.bottom) - i64::from(self.top)).ok()?;
            (width > 0 && height > 0).then_some((width, height))
        }
    }

    #[repr(C)]
    struct MonitorInfoExW {
        size: u32,
        monitor: Rect,
        work: Rect,
        flags: u32,
        device: [u16; 32],
    }

    #[link(name = "user32")]
    extern "system" {
        fn EnumWindows(callback: unsafe extern "system" fn(Hwnd, isize) -> i32, data: isize)
            -> i32;
        fn IsWindowVisible(window: Hwnd) -> i32;
        fn GetWindowTextLengthW(window: Hwnd) -> i32;
        fn GetWindowTextW(window: Hwnd, text: *mut u16, max_count: i32) -> i32;
        fn GetWindowRect(window: Hwnd, rect: *mut Rect) -> i32;
        fn EnumDisplayMonitors(
            dc: *mut c_void,
            clip: *const Rect,
            callback: unsafe extern "system" fn(Hmonitor, *mut c_void, *mut Rect, isize) -> i32,
            data: isize,
        ) -> i32;
        fn GetMonitorInfoW(monitor: Hmonitor, info: *mut MonitorInfoExW) -> i32;
    }

    // Tiny prefixes of the system DXGI COM interfaces. GDI display-device
    // ordinals are NOT DXGI adapter/output indices, especially on multi-GPU
    // machines. Resolve HMONITORs through DXGI rather than fabricating indices.
    // Only the methods up to EnumAdapters/EnumOutputs/GetDesc are needed.
    #[repr(C)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    const IID_DXGI_FACTORY: Guid = Guid {
        data1: 0x7b7166ec,
        data2: 0x21c7,
        data3: 0x44ae,
        data4: [0xb2, 0x1a, 0xc9, 0xae, 0x32, 0x1a, 0xe3, 0x69],
    };

    #[repr(C)]
    struct UnknownVtable {
        query_interface:
            unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32,
        add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
        release: unsafe extern "system" fn(*mut c_void) -> u32,
    }

    #[repr(C)]
    struct DxgiObjectVtable {
        unknown: UnknownVtable,
        // IDXGIObject's four methods, never invoked by this module.
        object_methods: [*const c_void; 4],
    }

    #[repr(C)]
    struct FactoryVtable {
        object: DxgiObjectVtable,
        enum_adapters: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32,
    }

    #[repr(C)]
    struct AdapterVtable {
        object: DxgiObjectVtable,
        enum_outputs: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32,
    }

    #[repr(C)]
    struct OutputVtable {
        object: DxgiObjectVtable,
        get_desc: unsafe extern "system" fn(*mut c_void, *mut OutputDesc) -> i32,
    }

    #[repr(C)]
    struct OutputDesc {
        device_name: [u16; 32],
        desktop_coordinates: Rect,
        attached_to_desktop: i32,
        rotation: u32,
        monitor: Hmonitor,
    }

    #[link(name = "dxgi")]
    extern "system" {
        fn CreateDXGIFactory(iid: *const Guid, factory: *mut *mut c_void) -> i32;
    }

    /// Owns exactly one COM reference, and stays on the enumeration thread.
    struct ComPtr(NonNull<c_void>);

    impl ComPtr {
        /// `raw` must be an owned reference returned by a successful COM call.
        unsafe fn from_raw(raw: *mut c_void) -> Option<Self> {
            NonNull::new(raw).map(Self)
        }

        /// `T` must be the correct repr(C) vtable prefix for this interface.
        unsafe fn vtable<T>(&self) -> &T {
            // SAFETY: COM interface pointers begin with a pointer to their
            // vtable. The caller guarantees T matches that live interface.
            unsafe { &**self.0.as_ptr().cast::<*const T>() }
        }
    }

    impl Drop for ComPtr {
        fn drop(&mut self) {
            // SAFETY: Every owned interface has the IUnknown vtable prefix and
            // one outstanding reference. Drop releases it exactly once.
            unsafe {
                (self.vtable::<UnknownVtable>().release)(self.0.as_ptr());
            }
        }
    }

    struct MonitorOutput {
        monitor: Hmonitor,
        adapter_index: u32,
        output_index: u32,
        bounds: (i32, i32, u32, u32),
    }

    pub(super) fn monitor_bounds(
        adapter_index: u32,
        output_index: u32,
    ) -> Option<(i32, i32, u32, u32)> {
        monitor_outputs()
            .into_iter()
            .find(|output| {
                output.adapter_index == adapter_index && output.output_index == output_index
            })
            .map(|output| output.bounds)
    }

    fn monitor_outputs() -> Vec<MonitorOutput> {
        let mut outputs = Vec::new();
        let mut raw = ptr::null_mut();
        // SAFETY: IID_IDXGIFactory is correct and raw is writable out storage.
        let result = unsafe { CreateDXGIFactory(&IID_DXGI_FACTORY, &mut raw) };
        if result < 0 {
            return outputs;
        }
        // SAFETY: Successful CreateDXGIFactory transfers an IDXGIFactory ref.
        let Some(factory) = (unsafe { ComPtr::from_raw(raw) }) else {
            return outputs;
        };
        for adapter_index in 0..u32::MAX {
            let mut raw = ptr::null_mut();
            // SAFETY: The live factory has the IDXGIFactory vtable prefix;
            // EnumAdapters writes one owned IDXGIAdapter reference on success.
            let result = unsafe {
                (factory.vtable::<FactoryVtable>().enum_adapters)(
                    factory.0.as_ptr(),
                    adapter_index,
                    &mut raw,
                )
            };
            if result < 0 {
                break;
            }
            // SAFETY: Successful EnumAdapters returns an owned adapter ref.
            let Some(adapter) = (unsafe { ComPtr::from_raw(raw) }) else {
                break;
            };
            for output_index in 0..u32::MAX {
                let mut raw = ptr::null_mut();
                // SAFETY: The live adapter has the IDXGIAdapter prefix and the
                // output storage receives an owned IDXGIOutput reference.
                let result = unsafe {
                    (adapter.vtable::<AdapterVtable>().enum_outputs)(
                        adapter.0.as_ptr(),
                        output_index,
                        &mut raw,
                    )
                };
                if result < 0 {
                    break;
                }
                // SAFETY: Successful EnumOutputs returns an owned output ref.
                let Some(output) = (unsafe { ComPtr::from_raw(raw) }) else {
                    break;
                };
                let mut desc = OutputDesc {
                    device_name: [0; 32],
                    desktop_coordinates: Rect::default(),
                    attached_to_desktop: 0,
                    rotation: 0,
                    monitor: ptr::null_mut(),
                };
                // SAFETY: GetDesc uses the IDXGIOutput prefix and writes the
                // correctly laid-out DXGI_OUTPUT_DESC supplied here.
                let result = unsafe {
                    (output.vtable::<OutputVtable>().get_desc)(output.0.as_ptr(), &mut desc)
                };
                if result >= 0 && desc.attached_to_desktop != 0 && !desc.monitor.is_null() {
                    if let Some((width, height)) = desc.desktop_coordinates.dimensions() {
                        outputs.push(MonitorOutput {
                            monitor: desc.monitor,
                            adapter_index,
                            output_index,
                            bounds: (
                                desc.desktop_coordinates.left,
                                desc.desktop_coordinates.top,
                                width,
                                height,
                            ),
                        });
                    }
                }
            }
        }
        outputs
    }

    struct Enumeration {
        sources: Vec<CaptureSourceDescriptor>,
        outputs: Vec<MonitorOutput>,
    }

    pub(super) fn list_sources() -> Vec<CaptureSourceDescriptor> {
        let mut enumeration = Enumeration {
            sources: Vec::new(),
            outputs: monitor_outputs(),
        };
        let context = (&mut enumeration as *mut Enumeration) as isize;
        // SAFETY: Both APIs invoke callbacks synchronously, on this thread, and
        // never retain context. It points to a live, uniquely borrowed context
        // throughout each call. Callback panics are contained at the ABI boundary.
        unsafe {
            EnumDisplayMonitors(ptr::null_mut(), ptr::null(), monitor_callback, context);
            EnumWindows(window_callback, context);
        }
        enumeration.sources
    }

    unsafe extern "system" fn window_callback(window: Hwnd, data: isize) -> i32 {
        let result = catch_unwind(AssertUnwindSafe(|| {
            if let Some(descriptor) = window_descriptor(window) {
                // SAFETY: list_sources passes a unique, live Enumeration pointer
                // and EnumWindows calls this synchronously on the same thread.
                let enumeration = unsafe { &mut *(data as *mut Enumeration) };
                enumeration.sources.push(descriptor);
            }
        }));
        i32::from(result.is_ok())
    }

    fn window_descriptor(window: Hwnd) -> Option<CaptureSourceDescriptor> {
        // SAFETY: The OS supplied this HWND; user32 revalidates it if the window
        // disappears during enumeration. These calls don't dereference it here.
        if unsafe { IsWindowVisible(window) } == 0 {
            return None;
        }
        // SAFETY: Same live-or-concurrently-destroyed OS handle as above.
        let length = unsafe { GetWindowTextLengthW(window) };
        if length <= 0 {
            return None;
        }
        // Bound allocations and allow for the title changing between calls.
        let capacity = length.min(32_767) + 1;
        let mut buffer = vec![0_u16; capacity as usize];
        // SAFETY: The writable buffer contains exactly capacity UTF-16 units.
        let copied = unsafe { GetWindowTextW(window, buffer.as_mut_ptr(), capacity) };
        if copied <= 0 {
            return None;
        }
        let title = String::from_utf16_lossy(&buffer[..copied as usize]);
        if title.trim().is_empty() {
            return None;
        }
        let mut rect = Rect::default();
        // SAFETY: rect is valid, writable RECT storage; user32 validates HWND.
        if unsafe { GetWindowRect(window, &mut rect) } == 0 {
            return None;
        }
        let (width, height) = rect.dimensions()?;
        Some(CaptureSourceDescriptor {
            id: format!("window:{}", window as usize),
            kind: CaptureSourceKind::Window,
            title: title.clone(),
            width,
            height,
            is_primary: false,
            source: CaptureSource::Window {
                hwnd: window as usize as u64,
                title,
            },
        })
    }

    unsafe extern "system" fn monitor_callback(
        monitor: Hmonitor,
        _dc: *mut c_void,
        _rect: *mut Rect,
        data: isize,
    ) -> i32 {
        let result = catch_unwind(AssertUnwindSafe(|| {
            // SAFETY: Same synchronous, unique context lifetime as window_callback.
            let enumeration = unsafe { &mut *(data as *mut Enumeration) };
            if let Some(descriptor) = monitor_descriptor(monitor, &enumeration.outputs) {
                enumeration.sources.push(descriptor);
            }
        }));
        i32::from(result.is_ok())
    }

    fn monitor_descriptor(
        monitor: Hmonitor,
        outputs: &[MonitorOutput],
    ) -> Option<CaptureSourceDescriptor> {
        // Skip a disappearing/unresolvable output instead of supplying invalid
        // DXGI adapter indices. Topology may change during this snapshot.
        let output = outputs.iter().find(|output| output.monitor == monitor)?;
        let mut info = MonitorInfoExW {
            size: std::mem::size_of::<MonitorInfoExW>() as u32,
            monitor: Rect::default(),
            work: Rect::default(),
            flags: 0,
            device: [0; 32],
        };
        // SAFETY: The extended struct has MONITORINFO's repr(C) prefix and its
        // full byte size in cbSize, as required to obtain the device name.
        if unsafe { GetMonitorInfoW(monitor, &mut info) } == 0 {
            return None;
        }
        let (width, height) = info.monitor.dimensions()?;
        let length = info.device.iter().position(|unit| *unit == 0).unwrap_or(32);
        let device = String::from_utf16_lossy(&info.device[..length]);
        if device.is_empty() {
            return None;
        }
        Some(CaptureSourceDescriptor {
            id: format!("monitor:{device}"),
            kind: CaptureSourceKind::Monitor,
            title: device,
            width,
            height,
            is_primary: info.flags & 1 != 0, // MONITORINFOF_PRIMARY
            source: CaptureSource::Monitor {
                adapter_index: output.adapter_index,
                output_index: output.output_index,
            },
        })
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn native_struct_layouts_match_the_windows_abi() {
            assert_eq!(std::mem::size_of::<Rect>(), 16);
            assert_eq!(std::mem::size_of::<MonitorInfoExW>(), 104);
            assert_eq!(std::mem::size_of::<Guid>(), 16);
            assert_eq!(std::mem::offset_of!(OutputDesc, attached_to_desktop), 80);
            assert_eq!(std::mem::offset_of!(OutputDesc, monitor), 88);
            let pointer_size = std::mem::size_of::<*const c_void>();
            assert_eq!(
                std::mem::offset_of!(FactoryVtable, enum_adapters),
                pointer_size * 7
            );
            assert_eq!(
                std::mem::offset_of!(AdapterVtable, enum_outputs),
                pointer_size * 7
            );
            assert_eq!(
                std::mem::offset_of!(OutputVtable, get_desc),
                pointer_size * 7
            );
        }

        #[test]
        fn desktop_dimensions_handle_negative_origins_and_invalid_rectangles() {
            assert_eq!(
                Rect {
                    left: -1920,
                    top: -100,
                    right: 0,
                    bottom: 980
                }
                .dimensions(),
                Some((1920, 1080))
            );
            assert_eq!(Rect::default().dimensions(), None);
            assert_eq!(
                Rect {
                    left: 1,
                    ..Rect::default()
                }
                .dimensions(),
                None
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovery_is_headless_safe_and_descriptors_are_consistent() {
        fn assert_serializable<T: Serialize + for<'de> Deserialize<'de>>() {}
        assert_serializable::<CaptureSourceDescriptor>();
        let sources = list_capture_sources();
        let mut ids = std::collections::HashSet::new();
        for descriptor in &sources {
            assert!(!descriptor.id.is_empty());
            assert!(ids.insert(&descriptor.id));
            assert!(!descriptor.title.trim().is_empty());
            assert!(descriptor.width > 0 && descriptor.height > 0);
            match (&descriptor.kind, &descriptor.source) {
                (CaptureSourceKind::Window, CaptureSource::Window { hwnd, title }) => {
                    assert_ne!(*hwnd, 0);
                    assert_eq!(title, &descriptor.title);
                    assert!(!descriptor.is_primary);
                }
                (CaptureSourceKind::Monitor, CaptureSource::Monitor { .. }) => {}
                _ => panic!("descriptor kind and native source disagree"),
            }
        }
        #[cfg(not(windows))]
        assert!(sources.is_empty());
    }
}
