package com.ygvlive.lanvox

import androidx.annotation.Keep
import java.nio.ByteBuffer

/** Private bridge to the existing app cdylib; IDs are checked nonces, never addresses. */
@Keep
internal object ProjectionNativeBridge {
    const val CONSENT_DENIED = 1
    const val CONTEXT_CHANGED = 2
    const val PROJECTION_REVOKED = 3
    const val SERVICE_FAILED = 4
    const val SURFACE_FAILED = 5
    const val INVALID_FRAME = 6
    const val OWNER_FAILED = 7
    const val ACTIVITY_DESTROYED = 8
    const val EXPLICIT_STOP = 9
    const val FIRST_FRAME_TIMEOUT = 10

    @Keep external fun nativeOperationCurrent(operation: String): Boolean
    @Keep external fun nativeSurfaceReady(operation: String, generation: Long, width: Int, height: Int): Boolean
    @Keep external fun nativeReserveImage(operation: String, generation: Long): Long
    @Keep external fun nativeSubmitImage(operation: String, generation: Long, ticket: Long,
        plane: ByteBuffer, offset: Int, capacity: Int, width: Int, height: Int,
        rowStride: Int, pixelStride: Int, format: Int, timestampNanos: Long): Boolean
    @Keep external fun nativeDropImage(operation: String, generation: Long, ticket: Long)
    @Keep external fun nativeBeginResize(operation: String, oldGeneration: Long): Long
    @Keep external fun nativeRevoke(operation: String, reason: Int)
    @Keep external fun nativeOwnerClosed(operation: String)
}
