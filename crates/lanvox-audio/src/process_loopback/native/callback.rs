use super::*;

#[derive(Default)]
struct Completion {
    seen: AtomicBool,
    invalid: AtomicBool,
    destroyed: AtomicBool,
    signal: Mutex<()>,
    wake: Condvar,
    #[cfg(test)]
    inject_panic: AtomicBool,
}
impl Completion {
    fn wait(&self) {
        let state = self.signal.lock().unwrap_or_else(|e| e.into_inner());
        let _ = self
            .wake
            .wait_timeout(state, OWNER_TICK)
            .unwrap_or_else(|e| e.into_inner());
    }
    fn notify(&self) {
        self.wake.notify_all();
    }
}
#[repr(C)]
struct Handler {
    vtable: *const IActivateAudioInterfaceCompletionHandler_Vtbl,
    refs: AtomicU32,
    ftm: AtomicPtr<c_void>,
    completion: Arc<Completion>,
}
static VTABLE: IActivateAudioInterfaceCompletionHandler_Vtbl =
    IActivateAudioInterfaceCompletionHandler_Vtbl {
        base__: IUnknown_Vtbl {
            QueryInterface: query,
            AddRef: add_ref,
            Release: release,
        },
        ActivateCompleted: completed,
    };
unsafe extern "system" fn add_ref(this: *mut c_void) -> u32 {
    let handler = unsafe { &*this.cast::<Handler>() };
    let previous = handler.refs.fetch_add(1, Ordering::Relaxed);
    if previous == u32::MAX {
        std::process::abort();
    }
    previous + 1
}
unsafe extern "system" fn release(this: *mut c_void) -> u32 {
    let handler = unsafe { &*this.cast::<Handler>() };
    let previous = handler.refs.fetch_sub(1, Ordering::Release);
    if previous == 0 {
        std::process::abort();
    }
    if previous != 1 {
        return previous - 1;
    }
    std::sync::atomic::fence(Ordering::Acquire);
    let handler = unsafe { Box::from_raw(this.cast::<Handler>()) };
    let ftm = handler.ftm.swap(std::ptr::null_mut(), Ordering::AcqRel);
    if !ftm.is_null() {
        drop(unsafe { IUnknown::from_raw(ftm) });
    }
    let completion = handler.completion.clone();
    // Only CPU state remains after this acknowledgement. No event handle can
    // still be touched by a callback because this was its final COM reference.
    drop(handler);
    completion.destroyed.store(true, Ordering::Release);
    completion.notify();
    0
}
unsafe extern "system" fn query(
    this: *mut c_void,
    iid: *const GUID,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe {
        out.write(std::ptr::null_mut());
    }
    if iid.is_null() || this.is_null() {
        return E_POINTER;
    }
    let iid = unsafe { &*iid };
    if *iid == IUnknown::IID
        || *iid == IActivateAudioInterfaceCompletionHandler::IID
        || *iid == IAgileObject::IID
    {
        unsafe {
            add_ref(this);
            out.write(this);
        }
        return S_OK;
    }
    if *iid == IMarshal::IID {
        let handler = unsafe { &*this.cast::<Handler>() };
        let ftm = handler.ftm.load(Ordering::Acquire);
        if let Some(ftm) = unsafe { IUnknown::from_raw_borrowed(&ftm) } {
            return unsafe { ftm.query(iid, out) };
        }
    }
    E_NOINTERFACE
}
unsafe extern "system" fn completed(this: *mut c_void, operation: *mut c_void) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    let handler = unsafe { &*this.cast::<Handler>() };
    let result = catch_unwind(AssertUnwindSafe(|| {
        #[cfg(test)]
        if handler
            .completion
            .inject_panic
            .swap(false, Ordering::AcqRel)
        {
            panic!("injected completion failure");
        }
        if operation.is_null() {
            handler.completion.invalid.store(true, Ordering::Release);
        } else {
            handler.completion.seen.store(true, Ordering::Release);
        }
        handler.completion.notify();
    }));
    if result.is_err() {
        handler.completion.invalid.store(true, Ordering::Release);
        if !operation.is_null() {
            handler.completion.seen.store(true, Ordering::Release);
        }
        handler.completion.notify();
    }
    S_OK
}
fn handler(
    completion: Arc<Completion>,
) -> Result<IActivateAudioInterfaceCompletionHandler, LoopbackError> {
    let value = Box::new(Handler {
        vtable: &VTABLE,
        refs: AtomicU32::new(1),
        ftm: AtomicPtr::new(std::ptr::null_mut()),
        completion,
    });
    let raw = Box::into_raw(value).cast::<c_void>();
    // The factory reference remains owned by this wrapper throughout FTM setup.
    let owner = unsafe { IActivateAudioInterfaceCompletionHandler::from_raw(raw) };
    let outer = unsafe { IUnknown::from_raw_borrowed(&raw) }.ok_or(LoopbackError::OwnerFailed)?;
    let ftm = unsafe { CoCreateFreeThreadedMarshaler(outer) }.map_err(native_error)?;
    unsafe { &*raw.cast::<Handler>() }
        .ftm
        .store(ftm.into_raw(), Ordering::Release);
    Ok(owner)
}
/// All fields are created, consumed, and released on the owner MTA. Callback
/// owns only CPU Completion, never this operation or its boxed PROPVARIANT.
pub(super) struct Activation {
    operation: Option<IActivateAudioInterfaceAsyncOperation>,
    handler: Option<IActivateAudioInterfaceCompletionHandler>,
    params: Option<Box<PROPVARIANT>>,
    completion: Arc<Completion>,
    drained: bool,
}
impl Activation {
    pub(super) fn begin(pid: u32, exclude: bool) -> Result<Self, LoopbackError> {
        let params = activation_blob(pid, exclude)?;
        let completion = Arc::new(Completion::default());
        let handler = handler(completion.clone())?;
        let operation = unsafe {
            ActivateAudioInterfaceAsync(
                VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
                &IAudioClient::IID,
                Some(&*params as *const PROPVARIANT),
                &handler,
            )
        }
        .map_err(native_error)?;
        Ok(Self {
            operation: Some(operation),
            handler: Some(handler),
            params: Some(params),
            completion,
            drained: false,
        })
    }
    pub(super) fn completed(&self) -> bool {
        self.completion.seen.load(Ordering::Acquire)
    }
    pub(super) fn callback_failed(&self) -> bool {
        self.completion.invalid.load(Ordering::Acquire)
    }
    pub(super) fn wait(&self) {
        self.completion.wait();
    }
    pub(super) fn take_result(&mut self) -> Result<IAudioClient, LoopbackError> {
        if !self.completed() || self.drained {
            return Err(LoopbackError::ActivationFailed);
        }
        self.drained = true;
        // Always drain Windows' result, including invalid/panicking callback.
        let mut hr = E_FAIL;
        let mut object: Option<IUnknown> = None;
        let outer = unsafe {
            self.operation
                .as_ref()
                .ok_or(LoopbackError::OwnerFailed)?
                .GetActivateResult(&mut hr, &mut object)
        };
        outer.map_err(native_error)?;
        hr.ok().map_err(native_error)?;
        if self.completion.invalid.load(Ordering::Acquire) {
            return Err(LoopbackError::OwnerFailed);
        }
        object
            .ok_or(LoopbackError::ActivationFailed)?
            .cast()
            .map_err(native_error)
    }
    /// Must run even after timeout/cancel/panic: no Cancel API exists. Retain
    /// parameters and apartment until late completion and callback destruction.
    pub(super) fn cleanup(&mut self) {
        while !self.completed() {
            self.wait();
        }
        if !self.drained {
            drop(self.take_result());
        }
        self.operation.take();
        self.handler.take();
        while !self.completion.destroyed.load(Ordering::Acquire) {
            self.wait();
        }
        self.params.take();
    }
}
impl Drop for Activation {
    fn drop(&mut self) {
        self.cleanup();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[repr(C)]
    struct Operation {
        vtable: *const IActivateAudioInterfaceAsyncOperation_Vtbl,
        refs: AtomicU32,
        outer: HRESULT,
        inner: HRESULT,
    }
    static OP_VTABLE: IActivateAudioInterfaceAsyncOperation_Vtbl =
        IActivateAudioInterfaceAsyncOperation_Vtbl {
            base__: IUnknown_Vtbl {
                QueryInterface: op_query,
                AddRef: op_add,
                Release: op_release,
            },
            GetActivateResult: op_result,
        };
    unsafe extern "system" fn op_query(
        this: *mut c_void,
        iid: *const GUID,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        unsafe {
            out.write(std::ptr::null_mut());
        }
        if iid.is_null() {
            return E_POINTER;
        }
        if unsafe { *iid } == IUnknown::IID
            || unsafe { *iid } == IActivateAudioInterfaceAsyncOperation::IID
        {
            unsafe {
                op_add(this);
                out.write(this);
            }
            S_OK
        } else {
            E_NOINTERFACE
        }
    }
    unsafe extern "system" fn op_add(this: *mut c_void) -> u32 {
        unsafe { &*this.cast::<Operation>() }
            .refs
            .fetch_add(1, Ordering::Relaxed)
            + 1
    }
    unsafe extern "system" fn op_release(this: *mut c_void) -> u32 {
        let old = unsafe { &*this.cast::<Operation>() }
            .refs
            .fetch_sub(1, Ordering::AcqRel);
        if old == 1 {
            drop(unsafe { Box::from_raw(this.cast::<Operation>()) });
        }
        old - 1
    }
    unsafe extern "system" fn op_result(
        this: *mut c_void,
        hr: *mut HRESULT,
        object: *mut *mut c_void,
    ) -> HRESULT {
        if hr.is_null() || object.is_null() {
            return E_POINTER;
        }
        let value = unsafe { &*this.cast::<Operation>() };
        unsafe {
            hr.write(value.inner);
            object.write(std::ptr::null_mut());
        }
        value.outer
    }
    fn operation(outer: HRESULT, inner: HRESULT) -> IActivateAudioInterfaceAsyncOperation {
        let value = Box::new(Operation {
            vtable: &OP_VTABLE,
            refs: AtomicU32::new(1),
            outer,
            inner,
        });
        unsafe { IActivateAudioInterfaceAsyncOperation::from_raw(Box::into_raw(value).cast()) }
    }
    #[test]
    fn synthetic_early_completion_checks_both_hresult_levels_and_null() {
        let _apartment = Apartment::new().unwrap();
        for (outer, inner, expected) in [
            (E_FAIL, S_OK, LoopbackError::ActivationFailed),
            (S_OK, E_ACCESSDENIED, LoopbackError::AccessDenied),
            (S_OK, S_OK, LoopbackError::ActivationFailed),
        ] {
            let completion = Arc::new(Completion::default());
            let callback = handler(completion.clone()).unwrap();
            let op = operation(outer, inner);
            unsafe { callback.ActivateCompleted(&op) }.unwrap(); // callback precedes owner context installation
            let mut activation = Activation {
                operation: Some(op),
                handler: Some(callback),
                params: Some(activation_blob(1, false).unwrap()),
                completion,
                drained: false,
            };
            assert!(matches!(activation.take_result(),Err(reason) if reason==expected));
            activation.cleanup();
            assert!(activation.completion.destroyed.load(Ordering::Acquire));
        }
    }
    #[test]
    fn synthetic_null_duplicate_completion_is_failclosed_without_reference_cycle() {
        let _apartment = Apartment::new().unwrap();
        let completion = Arc::new(Completion::default());
        let callback = handler(completion.clone()).unwrap();
        let op = operation(S_OK, S_OK);
        unsafe { (callback.vtable().ActivateCompleted)(callback.as_raw(), std::ptr::null_mut()) }
            .ok()
            .unwrap();
        unsafe { callback.ActivateCompleted(&op) }.unwrap();
        assert!(completion.invalid.load(Ordering::Acquire));
        drop(callback);
        assert!(completion.destroyed.load(Ordering::Acquire));
    }
    #[test]
    fn synthetic_late_completion_retains_owner_and_panic_never_crosses_com() {
        let _apartment = Apartment::new().unwrap();
        let completion = Arc::new(Completion::default());
        let callback = handler(completion.clone()).unwrap();
        let retained = callback.clone();
        let operation = operation(S_OK, E_ACCESSDENIED);
        let delayed = operation.clone();
        let mut activation = Activation {
            operation: Some(operation),
            handler: Some(callback),
            params: Some(activation_blob(123, false).unwrap()),
            completion: completion.clone(),
            drained: false,
        };
        let (release, wait) = std::sync::mpsc::channel();
        // Raw transfer is test-only within the same MTA. Both references are
        // owned exactly once, and callback itself is truly FTM aggregated.
        let callback_raw = retained.into_raw() as usize;
        let operation_raw = delayed.into_raw() as usize;
        let task = std::thread::spawn(move || {
            let _apartment = Apartment::new().unwrap();
            wait.recv().unwrap();
            let callback = unsafe {
                IActivateAudioInterfaceCompletionHandler::from_raw(callback_raw as *mut c_void)
            };
            let operation = unsafe {
                IActivateAudioInterfaceAsyncOperation::from_raw(operation_raw as *mut c_void)
            };
            unsafe { callback.ActivateCompleted(&operation) }.unwrap();
        });
        assert!(!activation.completed());
        assert!(activation.params.is_some());
        completion.inject_panic.store(true, Ordering::Release);
        release.send(()).unwrap();
        activation.cleanup();
        task.join().unwrap();
        assert!(completion.invalid.load(Ordering::Acquire));
        assert!(completion.destroyed.load(Ordering::Acquire));
        assert!(activation.params.is_none());
    }
    #[test]
    #[ignore = "explicit Windows COM/allocator/FTM ABI smoke; no ActivateAudioInterfaceAsync or audio capture"]
    fn com_blob_ftm_query_and_cross_apartment_smoke_without_audio_activation() {
        let _apartment = Apartment::new().unwrap();
        let blob = activation_blob(123, true).unwrap();
        unsafe {
            let raw = blob.as_raw().Anonymous.Anonymous;
            assert_eq!(raw.vt, 65);
            let bytes = raw.Anonymous.blob;
            assert_eq!(
                bytes.cbSize as usize,
                std::mem::size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>()
            );
            let value = bytes
                .pBlobData
                .cast::<AUDIOCLIENT_ACTIVATION_PARAMS>()
                .read_unaligned();
            assert_eq!(value.Anonymous.ProcessLoopbackParams.TargetProcessId, 123);
            assert_eq!(
                value.Anonymous.ProcessLoopbackParams.ProcessLoopbackMode,
                PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE
            );
        }
        let completion = Arc::new(Completion::default());
        let callback = handler(completion.clone()).unwrap();
        let agile: IAgileObject = callback.cast().unwrap();
        let marshal: IMarshal = callback.cast().unwrap();
        assert_eq!(
            callback.cast::<IUnknown>().unwrap(),
            agile.cast::<IUnknown>().unwrap()
        );
        assert_eq!(
            callback.cast::<IUnknown>().unwrap(),
            marshal.cast::<IUnknown>().unwrap()
        );
        drop(agile);
        drop(marshal);
        let stream = unsafe {
            windows::Win32::System::Com::Marshal::CoMarshalInterThreadInterfaceInStream(
                &IActivateAudioInterfaceCompletionHandler::IID,
                &callback,
            )
        }
        .unwrap();
        // Transfer a single COM stream reference. CoGetInterfaceAndReleaseStream
        // consumes it, so the receiving wrapper must not subsequently Release.
        let raw = stream.into_raw() as usize;
        std::thread::spawn(move || {
            use windows::Win32::System::Com::COINIT_APARTMENTTHREADED;
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                .ok()
                .unwrap();
            let stream = std::mem::ManuallyDrop::new(unsafe {
                windows::Win32::System::Com::IStream::from_raw(raw as *mut c_void)
            });
            let callback: IActivateAudioInterfaceCompletionHandler = unsafe {
                windows::Win32::System::Com::StructuredStorage::CoGetInterfaceAndReleaseStream(
                    &*stream,
                )
            }
            .unwrap();
            let op = operation(S_OK, S_OK);
            unsafe { callback.ActivateCompleted(&op) }.unwrap();
            drop(op);
            drop(callback);
            unsafe {
                CoUninitialize();
            }
        })
        .join()
        .unwrap();
        assert!(completion.seen.load(Ordering::Acquire));
        drop(callback);
        assert!(completion.destroyed.load(Ordering::Acquire));
    }
}
