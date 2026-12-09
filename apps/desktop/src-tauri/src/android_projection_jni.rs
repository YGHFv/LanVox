//! Private instance-method JNI exports for ProjectionNativeBridge (jni =0.21.1).
//! Mount only on Android. No VM/env/object/global reference is retained.

use jni::objects::{JByteBuffer, JObject, JString};
use jni::sys::{jboolean, jint, jlong, JNI_FALSE, JNI_TRUE};
use jni::JNIEnv;
use lanvox_video::{AndroidImageTicket, AndroidRgbaLayout, CaptureSize};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Arc;

const MAX_DIRECT_SPAN: usize = 64 * 1024 * 1024;
const MAX_DIMENSION: usize = 1280;
const MAX_PIXELS: usize = 921_600;
const RGBA_8888: jint = 1;

/// Validated native-minted identifier; it contains no room/media grant itself.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ProjectionOperation(String);

impl ProjectionOperation {
    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }

    fn parse(value: String) -> Result<Self, BridgeFault> {
        if value.len() != 32
            || !value
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(BridgeFault::Malformed);
        }
        Ok(Self(value))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum BridgeFault {
    Malformed,
    BoundaryFailure,
}

/// Native main manager adapter. All methods are exact-op, short/try-lock,
/// non-panicking (including Drop), and never call Kotlin under native locks.
pub(crate) trait ProjectionJniAdapter: Send + Sync {
    fn operation_current(&self, operation: &ProjectionOperation) -> Result<bool, BridgeFault>;
    fn surface_ready(
        &self,
        operation: &ProjectionOperation,
        generation: u64,
        width: usize,
        height: usize,
    ) -> Result<bool, BridgeFault>;
    fn reserve_image(
        &self,
        operation: &ProjectionOperation,
        generation: u64,
    ) -> Result<Option<u64>, BridgeFault>;
    /// Consume matching op+nonce FIRST, even if generation=0/mismatched.
    /// Generation0 denotes a malformed signed Java generation. If a ticket
    /// exists but generation is wrong, drop original and return Malformed.
    /// None means stale/missing exact nonce, never a latest-ticket fallback.
    fn consume_image(
        &self,
        operation: &ProjectionOperation,
        generation: u64,
        ticket: u64,
    ) -> Result<Option<AndroidImageTicket>, BridgeFault>;
    /// Synchronously copy rows through the original unique ticket; no borrowed
    /// bytes/pointer/JNI object may be retained or sent to another thread.
    /// Ticket is passed by value, never Box/Clone or rebound to a new stamp.
    /// Ok(false) is normal stale/throttle rejection; Err revokes original op.
    fn submit_image(
        &self,
        operation: &ProjectionOperation,
        ticket: AndroidImageTicket,
        layout: AndroidRgbaLayout,
        bytes: &[u8],
        timestamp_ns: u64,
    ) -> Result<bool, BridgeFault>;
    /// Idempotent nonce cleanup ignores caller generation; stored original
    /// op+nonce decides identity. Never clear a successor ticket on mismatch.
    fn drop_image(&self, operation: &ProjectionOperation, ticket: u64);
    fn begin_resize(
        &self,
        operation: &ProjectionOperation,
        expected_generation: u64,
    ) -> Result<Option<u64>, BridgeFault>;
    /// Synchronous root-first permanent original retirement, outside JNI locks.
    fn revoke(&self, operation: &ProjectionOperation, reason: jint);
    /// Java claims owner exited/resources/picker resolved. Manager must retire
    /// original root again and update only that op's cleanup tombstone.
    fn owner_closed(&self, operation: &ProjectionOperation) -> Result<(), BridgeFault>;
}

struct CallContext {
    operation: Option<ProjectionOperation>,
    adapter: Option<Arc<dyn ProjectionJniAdapter>>,
    ticket: Option<u64>,
}

impl CallContext {
    fn new() -> Self {
        Self {
            operation: None,
            adapter: None,
            ticket: None,
        }
    }

    fn connect(&mut self, env: &mut JNIEnv<'_>, raw: &JString<'_>) -> Result<(), BridgeFault> {
        // Parse FIRST; if adapter acquisition itself panics, original op remains
        // available for recovery. String.length is checked before UTF conversion.
        if jni_result(env.exception_check())? {
            // Resolve the original bounded ID for cleanup, then restore the
            // original throwable. Never execute an adapter action in this case.
            let pending = jni_result(env.exception_occurred())?;
            jni_result(env.exception_clear())?;
            let parsed = read_operation(env, raw);
            if let Ok(operation) = parsed {
                self.operation = Some(operation)
            }
            if env.exception_check().unwrap_or(true) {
                let _ = env.exception_clear();
            }
            let _ = env.throw(pending);
            return Err(BridgeFault::BoundaryFailure);
        }
        self.operation = Some(read_operation(env, raw)?);
        self.adapter = crate::android_screen_share::projection_jni_adapter();
        Ok(())
    }

    fn parts(&self) -> Option<(&dyn ProjectionJniAdapter, &ProjectionOperation)> {
        Some((self.adapter.as_deref()?, self.operation.as_ref()?))
    }

    fn fail_closed(&self, fault: BridgeFault) {
        // Keep failures in cleanup isolated: a panic dropping must not skip
        // root retirement, and neither may unwind across JNI. Never call Java.
        let Some(operation) = self.operation.as_ref() else {
            return;
        };
        let adapter = self
            .adapter
            .clone()
            .or_else(|| no_unwind(crate::android_screen_share::projection_jni_adapter).flatten());
        let Some(adapter) = adapter else { return };
        let reason = match fault {
            BridgeFault::Malformed => 6,       // Kotlin INVALID_FRAME
            BridgeFault::BoundaryFailure => 7, // Kotlin OWNER_FAILED
        };
        let _ = no_unwind(|| adapter.revoke(operation, reason));
        if let Some(ticket) = self.ticket {
            let _ = no_unwind(|| adapter.drop_image(operation, ticket));
        }
    }
}

fn no_unwind<T>(action: impl FnOnce() -> T) -> Option<T> {
    match catch_unwind(AssertUnwindSafe(action)) {
        Ok(value) => Some(value),
        Err(payload) => {
            std::mem::forget(payload);
            None
        }
    }
}

fn jni_result<T>(result: jni::errors::Result<T>) -> Result<T, BridgeFault> {
    result.map_err(|_| BridgeFault::BoundaryFailure)
}

fn read_operation(
    env: &mut JNIEnv<'_>,
    raw: &JString<'_>,
) -> Result<ProjectionOperation, BridgeFault> {
    if raw.is_null() || !jni_result(env.is_instance_of(raw, "java/lang/String"))? {
        return Err(BridgeFault::Malformed);
    }
    let length = jni_result(jni_result(env.call_method(raw, "length", "()I", &[]))?.i())?;
    if length != 32 {
        return Err(BridgeFault::Malformed);
    }
    // At most32 UTF16 units now: conversion cannot allocate an attacker-sized String.
    let value: String = jni_result(env.get_string(raw))?.into();
    ProjectionOperation::parse(value)
}

fn positive(raw: jlong) -> Result<u64, BridgeFault> {
    u64::try_from(raw)
        .ok()
        .filter(|value| *value > 0)
        .ok_or(BridgeFault::Malformed)
}

fn nonnegative(raw: jint) -> Result<usize, BridgeFault> {
    usize::try_from(raw).map_err(|_| BridgeFault::Malformed)
}

fn size(width: jint, height: jint) -> Result<(usize, usize), BridgeFault> {
    let width = nonnegative(width)?;
    let height = nonnegative(height)?;
    if width == 0
        || height == 0
        || width > MAX_DIMENSION
        || height > MAX_DIMENSION
        || width
            .checked_mul(height)
            .is_none_or(|pixels| pixels > MAX_PIXELS)
    {
        return Err(BridgeFault::Malformed);
    }
    Ok((width, height))
}

#[allow(clippy::too_many_arguments)] // Mirrors the fixed plane ABI; no Java objects in the pure validator.
fn checked_layout(
    width: jint,
    height: jint,
    row_stride: jint,
    pixel_stride: jint,
    offset: jint,
    limit: jint,
    direct_capacity: usize,
    format: jint,
) -> Result<(AndroidRgbaLayout, usize), BridgeFault> {
    let (width, height) = size(width, height)?;
    let offset = nonnegative(offset)?;
    let limit = nonnegative(limit)?;
    let row_stride = nonnegative(row_stride)?;
    let pixel_stride = nonnegative(pixel_stride)?;
    if format != RGBA_8888
        || pixel_stride != 4
        || offset > limit
        || limit > direct_capacity
        || limit > MAX_DIRECT_SPAN
        || row_stride > MAX_DIRECT_SPAN
    {
        return Err(BridgeFault::Malformed);
    }
    let row_bytes = width.checked_mul(4).ok_or(BridgeFault::Malformed)?;
    if row_stride < row_bytes {
        return Err(BridgeFault::Malformed);
    }
    let span = (height - 1)
        .checked_mul(row_stride)
        .and_then(|value| value.checked_add(row_bytes))
        .ok_or(BridgeFault::Malformed)?;
    if span > limit - offset || span > MAX_DIRECT_SPAN {
        return Err(BridgeFault::Malformed);
    }
    Ok((
        AndroidRgbaLayout {
            size: CaptureSize {
                width: width as u32,
                height: height as u32,
            },
            row_stride,
            pixel_stride,
            offset,
        },
        limit,
    ))
}

fn boundary<T: Copy>(
    env: &mut JNIEnv<'_>,
    fallback: T,
    action: impl FnOnce(&mut JNIEnv<'_>, &mut CallContext) -> Result<T, BridgeFault>,
) -> T {
    let mut context = CallContext::new();
    // Inspect pending exception AFTER action as well; no pending exception is
    // silently mapped to successful grant/cleanup. Keep Java exception pending
    // for the Kotlin handler, and do Rust-only cleanup without further JNI.
    let result = catch_unwind(AssertUnwindSafe(|| {
        let value = action(env, &mut context);
        if env.exception_check().unwrap_or(true) {
            Err(BridgeFault::BoundaryFailure)
        } else {
            value
        }
    }));
    match result {
        Ok(Ok(value)) => value,
        Ok(Err(fault)) => {
            let _ = no_unwind(|| context.fail_closed(fault));
            fallback
        }
        Err(payload) => {
            let _ = no_unwind(|| context.fail_closed(BridgeFault::BoundaryFailure));
            // A custom panic payload's destructor can itself panic; never let
            // that second unwind escape an extern boundary. Exceptional leak.
            std::mem::forget(payload);
            fallback
        }
    }
}

fn boolean(value: bool) -> jboolean {
    if value {
        JNI_TRUE
    } else {
        JNI_FALSE
    }
}

fn signed_id(value: Option<u64>) -> Result<jlong, BridgeFault> {
    match value {
        None => Ok(0),
        Some(value) if value > 0 => {
            jlong::try_from(value).map_err(|_| BridgeFault::BoundaryFailure)
        }
        Some(_) => Err(BridgeFault::BoundaryFailure),
    }
}

#[no_mangle]
pub extern "system" fn Java_com_ygvlive_lanvox_ProjectionNativeBridge_nativeOperationCurrent(
    mut env: JNIEnv<'_>,
    _this: JObject<'_>,
    operation: JString<'_>,
) -> jboolean {
    boundary(&mut env, JNI_FALSE, |env, call| {
        call.connect(env, &operation)?;
        let Some((adapter, op)) = call.parts() else {
            return Ok(JNI_FALSE);
        };
        adapter.operation_current(op).map(boolean)
    })
}

#[no_mangle]
pub extern "system" fn Java_com_ygvlive_lanvox_ProjectionNativeBridge_nativeSurfaceReady(
    mut env: JNIEnv<'_>,
    _this: JObject<'_>,
    operation: JString<'_>,
    generation: jlong,
    width: jint,
    height: jint,
) -> jboolean {
    boundary(&mut env, JNI_FALSE, |env, call| {
        call.connect(env, &operation)?;
        let generation = positive(generation)?;
        let (width, height) = size(width, height)?;
        let Some((adapter, op)) = call.parts() else {
            return Ok(JNI_FALSE);
        };
        adapter
            .surface_ready(op, generation, width, height)
            .map(boolean)
    })
}

#[no_mangle]
pub extern "system" fn Java_com_ygvlive_lanvox_ProjectionNativeBridge_nativeReserveImage(
    mut env: JNIEnv<'_>,
    _this: JObject<'_>,
    operation: JString<'_>,
    generation: jlong,
) -> jlong {
    boundary(&mut env, 0, |env, call| {
        call.connect(env, &operation)?;
        let generation = positive(generation)?;
        let Some((adapter, op)) = call.parts() else {
            return Ok(0);
        };
        let ticket = adapter.reserve_image(op, generation)?;
        call.ticket = ticket; // cleanup if native counter cannot fit signed Java long.
        signed_id(ticket)
    })
}

#[no_mangle]
#[allow(clippy::too_many_arguments)] // Exact Kotlin external instance-method ABI.
pub extern "system" fn Java_com_ygvlive_lanvox_ProjectionNativeBridge_nativeSubmitImage(
    mut env: JNIEnv<'_>,
    _this: JObject<'_>,
    operation: JString<'_>,
    generation: jlong,
    ticket: jlong,
    plane: JByteBuffer<'_>,
    offset: jint,
    capacity: jint,
    width: jint,
    height: jint,
    row_stride: jint,
    pixel_stride: jint,
    format: jint,
    timestamp_nanos: jlong,
) -> jboolean {
    boundary(&mut env, JNI_FALSE, |env, call| {
        call.ticket = positive(ticket).ok();
        call.connect(env, &operation)?;
        let nonce = positive(ticket)?;
        call.ticket = Some(nonce);
        let generation = positive(generation).unwrap_or(0);
        // Take exact nonce before examining layout or touching direct memory.
        let taken = match call.parts() {
            Some((adapter, op)) => adapter.consume_image(op, generation, nonce)?,
            None => return Ok(JNI_FALSE),
        };
        // Still validate malformed data when nonce was stale; malformed submit
        // revokes only parsed original op. A valid stale submit is ordinary false.
        if generation == 0 {
            return Err(BridgeFault::Malformed);
        }
        let timestamp_ns = positive(timestamp_nanos)?;
        if plane.is_null() || !jni_result(env.is_instance_of(&plane, "java/nio/ByteBuffer"))? {
            return Err(BridgeFault::Malformed);
        }
        let direct = jni_result(jni_result(env.call_method(&plane, "isDirect", "()Z", &[]))?.z())?;
        if !direct {
            return Err(BridgeFault::Malformed);
        }
        let actual_position =
            jni_result(jni_result(env.call_method(&plane, "position", "()I", &[]))?.i())?;
        let actual_limit =
            jni_result(jni_result(env.call_method(&plane, "limit", "()I", &[]))?.i())?;
        if actual_position != offset || actual_limit != capacity {
            return Err(BridgeFault::Malformed);
        }
        let direct_capacity = jni_result(env.get_direct_buffer_capacity(&plane))?;
        if jni_result(env.exception_check())? {
            return Err(BridgeFault::BoundaryFailure);
        }
        let (layout, length) = checked_layout(
            width,
            height,
            row_stride,
            pixel_stride,
            offset,
            capacity,
            direct_capacity,
            format,
        )?;
        let Some(taken) = taken else {
            return Ok(JNI_FALSE);
        };
        let address = jni_result(env.get_direct_buffer_address(&plane))?;
        if jni_result(env.exception_check())? {
            return Err(BridgeFault::BoundaryFailure);
        }
        if address.is_null() || address.addr().checked_add(length).is_none() {
            return Err(BridgeFault::Malformed);
        }
        // SAFETY: only the private Kotlin owner can call this production path.
        // It holds the original acquired Image open in its serialized callback
        // until this synchronous JNI call returns, then closes it in finally.
        // The checked direct ByteBuffer remains a local JNI reference here;
        // GetDirectBufferCapacity >= supplied limit <=64MiB <=isize::MAX.
        // No Java/native writer mutates or closes this Image concurrently. We
        // borrow u8 (alignment1), construct no slice beyond checked capacity,
        // and pass it only to synchronous original-ticket owned row copying.
        // Neither pointer, slice, jobject nor JNIEnv is retained or sent across
        // threads. A forged NewDirectByteBuffer with invalid storage is outside
        // the private caller contract; JNI cannot prove foreign pointer backing.
        let bytes = unsafe { std::slice::from_raw_parts(address.cast_const(), length) };
        let Some((adapter, op)) = call.parts() else {
            return Err(BridgeFault::BoundaryFailure);
        };
        adapter
            .submit_image(op, taken, layout, bytes, timestamp_ns)
            .map(boolean)
    })
}

#[no_mangle]
pub extern "system" fn Java_com_ygvlive_lanvox_ProjectionNativeBridge_nativeDropImage(
    mut env: JNIEnv<'_>,
    _this: JObject<'_>,
    operation: JString<'_>,
    generation: jlong,
    ticket: jlong,
) {
    boundary(&mut env, (), |env, call| {
        call.ticket = positive(ticket).ok();
        call.connect(env, &operation)?;
        let nonce = positive(ticket)?;
        call.ticket = Some(nonce);
        if let Some((adapter, op)) = call.parts() {
            adapter.drop_image(op, nonce)
        }
        positive(generation)?;
        Ok(())
    });
}

#[no_mangle]
pub extern "system" fn Java_com_ygvlive_lanvox_ProjectionNativeBridge_nativeBeginResize(
    mut env: JNIEnv<'_>,
    _this: JObject<'_>,
    operation: JString<'_>,
    generation: jlong,
) -> jlong {
    boundary(&mut env, 0, |env, call| {
        call.connect(env, &operation)?;
        let generation = positive(generation)?;
        let Some((adapter, op)) = call.parts() else {
            return Ok(0);
        };
        let next = adapter.begin_resize(op, generation)?;
        if next.is_some_and(|next| next <= generation) {
            return Err(BridgeFault::BoundaryFailure);
        }
        signed_id(next)
    })
}

#[no_mangle]
pub extern "system" fn Java_com_ygvlive_lanvox_ProjectionNativeBridge_nativeRevoke(
    mut env: JNIEnv<'_>,
    _this: JObject<'_>,
    operation: JString<'_>,
    reason: jint,
) {
    boundary(&mut env, (), |env, call| {
        call.connect(env, &operation)?;
        let Some((adapter, op)) = call.parts() else {
            return Ok(());
        };
        if !(1..=10).contains(&reason) {
            return Err(BridgeFault::Malformed);
        }
        adapter.revoke(op, reason);
        Ok(())
    });
}

#[no_mangle]
pub extern "system" fn Java_com_ygvlive_lanvox_ProjectionNativeBridge_nativeOwnerClosed(
    mut env: JNIEnv<'_>,
    _this: JObject<'_>,
    operation: JString<'_>,
) {
    boundary(&mut env, (), |env, call| {
        call.connect(env, &operation)?;
        let Some((adapter, op)) = call.parts() else {
            return Ok(());
        };
        // Completion is not a user stop. The manager closes the exact root
        // again while recording cleanup, preserving its original terminal cause.
        adapter.owner_closed(op)
    });
}

#[cfg(test)]
#[path = "android_projection_jni_tests.rs"]
mod tests;
