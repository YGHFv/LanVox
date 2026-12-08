use super::*;
use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicPtr, AtomicU32};
use windows::core::{imp, IUnknown, IUnknown_Vtbl, Interface, GUID, HRESULT, PROPVARIANT};
use windows::Win32::Foundation::*;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::Marshal::IMarshal;
use windows::Win32::System::Com::{
    CoCreateFreeThreadedMarshaler, CoInitializeEx, CoTaskMemAlloc, CoUninitialize, IAgileObject,
    COINIT_MULTITHREADED,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::*;
use windows::Win32::System::Variant::VT_BLOB;
use windows::Win32::UI::WindowsAndMessaging::{GetWindowThreadProcessId, IsWindow};

mod callback;
use callback::Activation;

fn native_error(error: windows::core::Error) -> LoopbackError {
    match error.code().0 as u32 {
        0x80070005 => LoopbackError::AccessDenied,
        0x88890004 | 0x88890010 => LoopbackError::DeviceLost,
        0x88890008 | 0x80004001 => LoopbackError::UnsupportedFormat,
        _ => LoopbackError::ActivationFailed,
    }
}
struct Apartment;
impl Apartment {
    fn new() -> Result<Self, LoopbackError> {
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED)
                .ok()
                .map_err(native_error)?;
        }
        Ok(Self)
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe {
            CoUninitialize();
        }
    }
}
struct OwnedHandle(HANDLE);
impl OwnedHandle {
    fn event() -> Result<Self, LoopbackError> {
        unsafe {
            CreateEventW(None, false, false, None)
                .map(Self)
                .map_err(native_error)
        }
    }
}
impl Drop for OwnedHandle {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}
// Kernel handles can be waited/query-only on any thread. The sole owning wrapper
// is Arc-held, never exposes ownership, and closes once on final drop.
unsafe impl Send for OwnedHandle {}
unsafe impl Sync for OwnedHandle {}

pub(super) struct ProcessPin {
    handle: OwnedHandle,
    hwnd: isize,
    pid: u32,
    tid: u32,
    created: u64,
}
impl ProcessPin {
    pub(super) fn matches_window_identity(
        &self,
        hwnd: u64,
        pid: u32,
        tid: u32,
        created: u64,
    ) -> bool {
        isize::try_from(hwnd).ok() == Some(self.hwnd)
            && self.pid == pid
            && self.tid == tid
            && self.created == created
            && self.validate().is_ok()
    }

    pub(super) fn from_window(value: u64) -> Result<Self, LoopbackError> {
        let hwnd = isize::try_from(value).map_err(|_| LoopbackError::IdentityChanged)?;
        if !unsafe { IsWindow(HWND(hwnd)) }.as_bool() {
            return Err(LoopbackError::IdentityChanged);
        }
        let mut pid = 0;
        let tid = unsafe { GetWindowThreadProcessId(HWND(hwnd), Some(&mut pid)) };
        if pid == 0 || tid == 0 || pid == unsafe { GetCurrentProcessId() } {
            return Err(LoopbackError::IdentityChanged);
        }
        let pin = Self::open(pid, hwnd, tid)?;
        reject_self_tree(&pin)?;
        pin.validate()?;
        Ok(pin)
    }
    fn current() -> Result<Self, LoopbackError> {
        Self::open(unsafe { GetCurrentProcessId() }, 0, 0)
    }
    fn open(pid: u32, hwnd: isize, tid: u32) -> Result<Self, LoopbackError> {
        let handle = OwnedHandle(
            unsafe {
                OpenProcess(
                    PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                    false,
                    pid,
                )
            }
            .map_err(native_error)?,
        );
        let created = process_creation(handle.0)?;
        Ok(Self {
            handle,
            hwnd,
            pid,
            tid,
            created,
        })
    }
    fn validate(&self) -> Result<(), LoopbackError> {
        let wait = unsafe { WaitForSingleObject(self.handle.0, 0) };
        if wait == WAIT_OBJECT_0 {
            return Err(LoopbackError::TargetExited);
        }
        if wait != WAIT_TIMEOUT || process_creation(self.handle.0)? != self.created {
            return Err(LoopbackError::IdentityChanged);
        }
        if self.hwnd != 0 {
            let mut pid = 0;
            let tid = unsafe { GetWindowThreadProcessId(HWND(self.hwnd), Some(&mut pid)) };
            if !unsafe { IsWindow(HWND(self.hwnd)) }.as_bool() || pid != self.pid || tid != self.tid
            {
                return Err(LoopbackError::IdentityChanged);
            }
        }
        Ok(())
    }
}
fn reject_self_tree(pin: &ProcessPin) -> Result<(), LoopbackError> {
    let snapshot = OwnedHandle(
        unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }.map_err(native_error)?,
    );
    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut parents = std::collections::HashMap::new();
    unsafe { Process32FirstW(snapshot.0, &mut entry) }.map_err(native_error)?;
    loop {
        if parents.len() >= 65_536 {
            return Err(LoopbackError::IdentityChanged);
        }
        parents.insert(entry.th32ProcessID, entry.th32ParentProcessID);
        if unsafe { Process32NextW(snapshot.0, &mut entry) }.is_err() {
            break;
        }
    }
    let mut current = pin.pid;
    let mut child_created = pin.created;
    for _ in 0..128 {
        if current == unsafe { GetCurrentProcessId() } {
            return Err(LoopbackError::IdentityChanged);
        }
        let Some(parent) = parents.get(&current).copied().filter(|pid| *pid != 0) else {
            return Ok(());
        };
        let Ok(parent_pin) = ProcessPin::open(parent, 0, 0) else {
            return Ok(());
        };
        // A reused parent PID born after the child cannot be its ancestor.
        if parent_pin.created > child_created {
            return Ok(());
        }
        child_created = parent_pin.created;
        current = parent;
    }
    Err(LoopbackError::IdentityChanged)
}
fn process_creation(handle: HANDLE) -> Result<u64, LoopbackError> {
    let (mut created, mut exited, mut kernel, mut user) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    unsafe { GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user) }
        .map_err(native_error)?;
    Ok((u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
}
fn activation_blob(pid: u32, exclude: bool) -> Result<Box<PROPVARIANT>, LoopbackError> {
    let value = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: pid,
                ProcessLoopbackMode: if exclude {
                    PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE
                } else {
                    PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE
                },
            },
        },
    };
    let n = std::mem::size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>();
    let p = unsafe { CoTaskMemAlloc(n) }.cast::<AUDIOCLIENT_ACTIVATION_PARAMS>();
    if p.is_null() {
        return Err(LoopbackError::OwnerFailed);
    }
    // No fallible operation precedes transfer to PROPVARIANT, which exclusively
    // owns this COM allocation. Its location stays boxed through async cleanup.
    unsafe {
        p.write(value);
        Ok(Box::new(PROPVARIANT::from_raw(imp::PROPVARIANT {
            Anonymous: imp::PROPVARIANT_0 {
                Anonymous: imp::PROPVARIANT_0_0 {
                    vt: VT_BLOB.0,
                    wReserved1: 0,
                    wReserved2: 0,
                    wReserved3: 0,
                    Anonymous: imp::PROPVARIANT_0_0_0 {
                        blob: imp::BLOB {
                            cbSize: n as u32,
                            pBlobData: p.cast(),
                        },
                    },
                },
            },
        })))
    }
}

struct CloseGateOnExit<'a>(&'a GameAudioSourceGate);
impl Drop for CloseGateOnExit<'_> {
    fn drop(&mut self) {
        self.0.close();
    }
}
struct Running<'a>(&'a IAudioClient);
impl Drop for Running<'_> {
    fn drop(&mut self) {
        let _ = unsafe { self.0.Stop() };
    }
}
struct Packet<'a> {
    client: &'a IAudioCaptureClient,
    frames: u32,
}
impl Drop for Packet<'_> {
    fn drop(&mut self) {
        let _ = unsafe { self.client.ReleaseBuffer(self.frames) };
    }
}

pub(super) fn run(shared: &Arc<Shared>, mode: LoopbackCaptureMode) -> Result<(), LoopbackError> {
    let _apartment = Apartment::new()?;
    let (pin, exclude) = match mode {
        LoopbackCaptureMode::IncludeTree(value) => (value.pin, false),
        LoopbackCaptureMode::ExcludeLanVoxTree => (Arc::new(ProcessPin::current()?), true),
        LoopbackCaptureMode::Disabled => return Err(LoopbackError::Disabled),
    };
    while !shared.armed.load(Ordering::Acquire) && shared.gate.is_current() {
        pin.validate()?;
        shared.wait();
    }
    if !shared.gate.is_current() {
        return Ok(());
    }
    pin.validate()?;
    shared.phase(LoopbackPhase::ActivationPending);
    let mut activation = Activation::begin(pin.pid, exclude)?;
    let _close_before_cleanup = CloseGateOnExit(&shared.gate);
    let deadline = Instant::now() + ACTIVATION_TIMEOUT;
    while !activation.completed() {
        if shared.gate.is_current() {
            if activation.callback_failed() {
                shared.stop(LoopbackError::OwnerFailed);
            } else if let Err(reason) = pin.validate() {
                shared.stop(reason);
            } else if Instant::now() >= deadline {
                shared.stop(LoopbackError::Timeout);
            }
        }
        // Cancellation cannot cancel Windows. Keep the entire MTA/context alive
        // until late completion. Completion wait is bounded and has no stop spin.
        activation.wait();
    }
    let result = activation.take_result();
    if !shared.gate.is_current() {
        drop(result);
        activation.cleanup();
        return Ok(());
    }
    let client = match result {
        Ok(client) => client,
        Err(reason) => {
            shared.stop(reason);
            return Err(reason);
        }
    };
    let _close_before_client_release = CloseGateOnExit(&shared.gate);
    activation.cleanup();
    pin.validate()?;
    if !shared.gate.is_current() {
        return Ok(());
    }
    capture(shared, &pin, &client)
}
fn capture(
    shared: &Arc<Shared>,
    pin: &ProcessPin,
    client: &IAudioClient,
) -> Result<(), LoopbackError> {
    // Process loopback's virtual client need not implement GetMixFormat. Fixed
    // PCM16 stereo48k is explicit; unsupported initialization never falls back.
    let format = WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_PCM as u16,
        nChannels: 2,
        nSamplesPerSec: 48_000,
        nAvgBytesPerSec: 192_000,
        nBlockAlign: 4,
        wBitsPerSample: 16,
        cbSize: 0,
    };
    unsafe {
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
            200_000,
            0,
            &format,
            None,
        )
    }
    .map_err(native_error)?;
    let event = OwnedHandle::event()?;
    unsafe { client.SetEventHandle(event.0) }.map_err(native_error)?;
    let capture: IAudioCaptureClient = unsafe { client.GetService() }.map_err(native_error)?;
    if !shared.gate.is_current() {
        return Ok(());
    }
    unsafe { client.Start() }.map_err(native_error)?;
    let _running = Running(client);
    let _close_before_audio_cleanup = CloseGateOnExit(&shared.gate);
    shared.phase(LoopbackPhase::ReadyNoPackets);
    let mut framer = super::framing::Framer::new();
    while shared.gate.is_current() {
        pin.validate()?;
        let wait = unsafe { WaitForMultipleObjects(&[pin.handle.0, event.0], false, 20) };
        if wait == WAIT_OBJECT_0 {
            return Err(LoopbackError::TargetExited);
        }
        if wait == WAIT_FAILED {
            return Err(LoopbackError::DeviceLost);
        }
        for _ in 0..16 {
            if !shared.gate.is_current() {
                break;
            }
            if unsafe { capture.GetNextPacketSize() }.map_err(native_error)? == 0 {
                break;
            }
            // Identity is acquired before borrowing/copying the native packet.
            let Some(stamp) = shared.gate.stamp() else {
                break;
            };
            let (mut data, mut frames, mut flags, mut device, mut qpc) =
                (std::ptr::null_mut(), 0, 0, 0, 0);
            unsafe {
                capture.GetBuffer(
                    &mut data,
                    &mut frames,
                    &mut flags,
                    Some(&mut device),
                    Some(&mut qpc),
                )
            }
            .map_err(native_error)?;
            if frames == 0 {
                break;
            } // S_BUFFER_EMPTY success owns no packet.
            let packet = Packet {
                client: &capture,
                frames,
            };
            if frames > 48_000 || flags & AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0 as u32 != 0 {
                framer.reset();
                drop(packet);
                continue;
            }
            let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
            if data.is_null() && !silent {
                return Err(LoopbackError::DeviceLost);
            }
            let discontinuity = flags & AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0 as u32 != 0;
            let count = frames as usize;
            let mut pcm = Vec::with_capacity(count);
            for i in 0..count {
                let sample = if silent {
                    [0.0, 0.0]
                } else {
                    let ptr = data.cast::<i16>();
                    unsafe {
                        [
                            ptr.add(i * 2).read_unaligned() as f32 / 32768.0,
                            ptr.add(i * 2 + 1).read_unaligned() as f32 / 32768.0,
                        ]
                    }
                };
                pcm.push(sample);
            }
            drop(packet); // Driver buffer never reaches framing/encoding/queues.
            framer.feed_packet(pcm, qpc, stamp, discontinuity, |frame| shared.push(frame));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Child, Command, Stdio};
    struct ChildGuard(Child);
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    struct ToneOutput {
        output: HWAVEOUT,
        header: Box<WAVEHDR>,
        _pcm: Vec<i16>,
        prepared: bool,
    }
    impl Drop for ToneOutput {
        fn drop(&mut self) {
            unsafe {
                let _ = waveOutReset(self.output);
                if self.prepared {
                    let _ = waveOutUnprepareHeader(
                        self.output,
                        &mut *self.header,
                        std::mem::size_of::<WAVEHDR>() as u32,
                    );
                }
                let _ = waveOutClose(self.output);
            }
        }
    }
    #[test]
    #[ignore = "task-owned stereo signal generator; launched only by explicit process-loopback smoke"]
    fn task_owned_stereo_tone_generator() {
        if std::env::var("LANVOX_TASK_OWNED_TONE_CHILD").as_deref() != Ok("1") {
            return;
        }
        let rate = 48_000usize;
        let mut pcm = Vec::with_capacity(rate * 8 * 2);
        for i in 0..rate * 8 {
            let t = i as f32 / rate as f32;
            pcm.push(((std::f32::consts::TAU * 400.0 * t).sin() * 6500.0) as i16);
            pcm.push(((std::f32::consts::TAU * 800.0 * t).sin() * 6500.0) as i16);
        }
        let format = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: 2,
            nSamplesPerSec: 48_000,
            nAvgBytesPerSec: 192_000,
            nBlockAlign: 4,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        let mut output = HWAVEOUT::default();
        assert_eq!(
            unsafe { waveOutOpen(Some(&mut output), WAVE_MAPPER, &format, 0, 0, CALLBACK_NULL) },
            0
        );
        let header = Box::new(WAVEHDR {
            lpData: windows::core::PSTR(pcm.as_mut_ptr().cast()),
            dwBufferLength: (pcm.len() * 2) as u32,
            ..Default::default()
        });
        let mut tone = ToneOutput {
            output,
            header,
            _pcm: pcm,
            prepared: false,
        };
        let size = std::mem::size_of::<WAVEHDR>() as u32;
        assert_eq!(
            unsafe { waveOutPrepareHeader(output, &mut *tone.header, size) },
            0
        );
        tone.prepared = true;
        assert_eq!(unsafe { waveOutWrite(output, &mut *tone.header, size) }, 0);
        // The driver owns header and PCM until reset returns. No other audio is
        // rendered/captured by this helper, and the test parent owns its PID.
        let deadline = Instant::now() + Duration::from_secs(8);
        while Instant::now() < deadline {
            std::thread::sleep(OWNER_TICK);
        }
        drop(tone);
    }
    #[test]
    #[ignore = "explicit task-owned audio playback+include capture; requires LANVOX_EXPLICIT_LOOPBACK_TONE_SMOKE=1"]
    fn task_owned_include_capture_has_distinct_stereo_and_closes_exact_source() {
        assert_eq!(
            std::env::var("LANVOX_EXPLICIT_LOOPBACK_TONE_SMOKE").as_deref(),
            Ok("1"),
            "explicit device validation opt-in required"
        );
        let child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "process_loopback::native::tests::task_owned_stereo_tone_generator",
                "--ignored",
                "--nocapture",
            ])
            .env("LANVOX_TASK_OWNED_TONE_CHILD", "1")
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let child = ChildGuard(child);
        // Deliberately private test pin permits task-owned child. Production
        // IncludeTree rejects LanVox descendants to avoid playback recapture.
        let pin = ProcessPin::open(child.0.id(), 0, 0).unwrap();
        let selection = LoopbackSelection { pin: Arc::new(pin) };
        let gate = GameAudioSourceGate::new();
        let revoked = Arc::new(AtomicBool::new(false));
        let observer = revoked.clone();
        gate.install_observer(Arc::new(move || {
            observer.store(true, Ordering::Release);
        }))
        .unwrap();
        let (receiver, mut owner) =
            prepare_process_loopback(LoopbackCaptureMode::IncludeTree(selection), gate.clone())
                .unwrap();
        owner.arm().unwrap();
        let deadline = Instant::now() + Duration::from_secs(6);
        let mut blocks = Vec::new();
        while Instant::now() < deadline && blocks.len() < 80 {
            if let Some(block) = receiver.try_recv() {
                blocks.push(block);
            } else {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        owner.request_stop();
        assert!(revoked.load(Ordering::Acquire));
        assert!(receiver.try_recv().is_none());
        assert!(
            owner.join_timeout(Duration::from_secs(2)),
            "native cleanup unconfirmed"
        );
        assert!(
            blocks.len() >= 10,
            "no sufficient task-owned captured PCM: {:?}",
            owner.status()
        );
        let mut l400 = 0.0f64;
        let mut l800 = 0.0f64;
        let mut r400 = 0.0f64;
        let mut r800 = 0.0f64;
        for block in &blocks {
            for (channel, sums) in [(0, (&mut l400, &mut l800)), (1, (&mut r400, &mut r800))] {
                let mut projection = [(0.0f64, 0.0f64); 2];
                for (i, sample) in block.frame().samples.iter().enumerate() {
                    for (bin, hz) in [400.0, 800.0].iter().enumerate() {
                        let phase = std::f64::consts::TAU * hz * i as f64 / 48_000.0;
                        projection[bin].0 += f64::from(sample[channel]) * phase.cos();
                        projection[bin].1 += f64::from(sample[channel]) * phase.sin();
                    }
                }
                *sums.0 += projection[0].0.powi(2) + projection[0].1.powi(2);
                *sums.1 += projection[1].0.powi(2) + projection[1].1.powi(2);
            }
        }
        assert!(
            l400 > 1.0 && r800 > 1.0 && l400 > l800 * 4.0 && r800 > r400 * 4.0,
            "stereo tone separation absent {l400} {l800} {r400} {r800}"
        );
    }
}
