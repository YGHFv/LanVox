/* Private diagnostic ABI. Never included by the product library. */
#ifndef LANVOX_NATIVE_INIT_V1_H
#define LANVOX_NATIVE_INIT_V1_H

struct lanvox_native_init;

/* No remote FD has been transferred at this point. NULL is ordinary setup
 * failure. Caller must already have selected the private absolute config. */
struct lanvox_native_init *lanvox_native_init_create(void);

/* Irreversible child-local FD transfer. This returns only on native success.
 * Every failure exits the entire fresh helper without touching the integer
 * again. early=1 requests the existing nonexistent-protocol qualification. */
void lanvox_native_init_connect(struct lanvox_native_init *owner,
                               int remote_fd, int early);

/* Valid only after successful connect, exactly once, on the creating thread. */
void lanvox_native_init_disconnect(struct lanvox_native_init *owner);

/* Valid after create before connect, or after successful disconnect. */
void lanvox_native_init_destroy(struct lanvox_native_init *owner);

#include <stddef.h>
#include <stdint.h>
/* Opt-in C8f diagnostic subset; qualification is recorded separately. All calls on creating thread.
 * No borrowed pointer is returned. No ingress, frame IPC or CaptureReady claim.
 * create_stream preallocates core+node identity before raw FD transfer, under
 * the distinct exact two-module client config. Call ordinary connect(early=0).
 * Caller owns fresh exec/config/loader identity/deadline/PDEATHSIG and actual
 * wait; numeric fields never authorize process supervision.
 */
struct lanvox_native_init *lanvox_native_init_create_stream(const char *marker,
                                                           uint64_t operation);
/* Once, after successful core connect. Failure still requires stop before
 * core disconnect. Caller MUST compare original PortalStream.node against
 * actual private server SourceReady node before passing source_node here.
 * target ID is metadata; the private server still must verify Client/Node/Port
 * and create the exact Link. No AUTOCONNECT/session manager or RT_PROCESS. */
int lanvox_native_stream_start(struct lanvox_native_init *owner, uint32_t source_node);
/* Nonblocking loop iteration:0=ongoing;<0=sticky native failure. A zero result
 * is not stream/frame readiness. Caller imposes an absolute monotonic budget. */
int lanvox_native_stream_step(struct lanvox_native_init *owner);
struct lanvox_native_stream_stats {
    uint64_t dequeued, queued, queue_errors, copied, full_drops;
    uint32_t node_id;
    int format_ok;
};
/* Copies a child-owned3072byte BGRx frame to caller storage, never SPA memory.
 * 1=copied,0=no owned frame,<0=error. Capacity>=3072. Does not publish IPC. */
int lanvox_native_stream_take(struct lanvox_native_init *owner, void *pixels,
                             size_t capacity, struct lanvox_native_stream_stats *stats);
/* Explicit normal-stop barrier, once while healthy. Removes stream listener,
 * prevents all future step/take calls and clears the owned slot. No disconnect,
 * no error clearing. Caller ACKs only on0, then waits solely on private control
 * under the original deadline. Parent then server Stop/Stopped/actualwait0;
 * helper receives FinalStop, calls stop/core disconnect/destroy WITHOUT any
 * intervening native dispatch. No generic peer-error suppression is allowed.
 * Abnormal authority/server loss before the barrier remains separate failure.
 */
int lanvox_native_stream_quiesce(struct lanvox_native_init *owner,
                                struct lanvox_native_stream_stats *stats);
/* Exactly one stop attempt, even after sticky error. Disables process work,
 * disconnects/destroys stream and leaves loop; returns failure if any native
 * or queue error. Caller then ordinary core disconnect/destroy, or process exit.
 * This is not actual child wait/authority release/parent cleanup success. */
int lanvox_native_stream_stop(struct lanvox_native_init *owner,
                             struct lanvox_native_stream_stats *stats);

/* Opt-in C8g credit mode; qualification is tracked separately. This locks
 * credit-required before a stream/callback can exist. Same exact marker/op and
 * stream config as create_stream; default constructor/mode remain unchanged.
 * All functions, including ordinary connect/start/step/take/quiesce/stop/core
 * teardown, are nonconcurrent and on the creating thread. Credit stream
 * start/step/take/quiesce/stop and new calls reject a wrong thread with -EPERM;
 * this is not a synchronization primitive or arbitrary concurrent-use safety.
 */
struct lanvox_native_init *lanvox_native_init_create_credit_stream(const char *marker,
                                                                  uint64_t operation);
/* Metadata-only:1=actual negotiated fixed format,0=waiting,<0=error. Optional
 * stats has the existing ABI. No dispatch/dequeue/copy/take/credit consumption. */
int lanvox_native_stream_credit_format_ready(struct lanvox_native_init *owner,
                                             struct lanvox_native_stream_stats *stats);
/* Accept exactly one credit only when format-ready/no armed/no owned slot.
 * 0=accepted, possibly copied synchronously; not wire acknowledgement, ingress
 * acceptance or readiness. -EAGAIN=not format-ready;-EBUSY=armed or slot full.
 * One immediate original input_process attempt handles an already queued input;
 * otherwise credit stays armed. One successful dequeue consumes the credit;
 * its unique queue epilogue always runs, and any native failure remains sticky.
 * Existing take then retrieves the owned frame without acquiring another SPA
 * buffer. Credit mode quiesce refuses armed/slot-full, rather than discard it.
 * Stop/error/format-loss revoke credit. No external authority/ticket is accepted
 * or proven by this C API: caller custody/IPC/wrapper remain separate work.
 */
int lanvox_native_stream_arm_credit(struct lanvox_native_init *owner);

#endif
