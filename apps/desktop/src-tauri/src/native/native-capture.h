/* Standalone native helper ABI. Linux product capture remains disabled. */
#ifndef LANVOX_NATIVE_CAPTURE_V1_H
#define LANVOX_NATIVE_CAPTURE_V1_H
#include <stddef.h>
#include <stdint.h>
#define LVNC_ABI 1u
#define LVNC_MAX_DIMENSION 8192u
#define LVNC_MAX_PIXELS 8294400u
#define LVNC_MAX_FRAME_BYTES 33177600u
#define LVNC_MAX_PLANE_BYTES 67108864u
#define LVNC_MAX_SOURCE_STRIDE 65536u
#define LVNC_CHUNK_BYTES 65472u
#define LVNC_EMPTY_WINDOW_NS 100000000ull
#define LVNC_CONFIG_PREFIX "/usr/share/lanvox/pipewire"
#define LVNC_CONFIG_NAME "capture-client.conf"
#define LVNC_CONFIG_PATH LVNC_CONFIG_PREFIX "/" LVNC_CONFIG_NAME
/* Format is LXFP/LXCT numeric format, not SPA enum:1=BGRx,2=RGBx. */
struct lvnc_config {
    uint32_t abi;
    uint32_t source_node;
    uint64_t operation;
    uint64_t epoch;
    uint32_t reserved[2];
}; /* expected repr(C):size32,align8,op@8,epoch@16,reserved@24 */
/* Native node IDs are1..INT_MAX:fixed0.3.48 formats target_id as signed. */
struct lvnc_format {
    uint32_t source_node, input_node;
    uint32_t width, height, stride, format, bytes, reserved;
    uint64_t generation;
}; /* size40,align8,generation@32 */
struct lvnc_status {
    uint64_t dequeued, queued, queue_errors, copied;
    uint64_t request, generation;
    uint32_t phase, input_node, stream_state, error;
}; /* size64,align8,phase@48;phase0=idle,1=armed,2=full,3=failed,4=stopped */
struct lvnc_empty {
    uint64_t request, generation, dequeued, queued;
    uint32_t errors, reserved;
}; /* size40,align8;proof refers ONLY to exact native state, not parent raw cancel. */
struct lvnc_owner;
/* Pre-FDtransfer setup. Requires fixed root-owned exact installed config and
 * no overrides/fragments/fallback. NULL=ordinary setup failure, errno reason.
 * All other calls are creating-thread only, nonconcurrent. No pixel pointer is
 * returned. Counter/format metadata never grants capture or submit authority. */
struct lvnc_owner *lvnc_create(const struct lvnc_config *config);
/* Fresh-helper-only irreversible transfer. Consumed rawfd never reused even
 * on native NULL/error; every failure here _exit, no arbitrary RAII cleanup. */
void lvnc_connect_fd(struct lvnc_owner *owner, int rawfd);
int lvnc_start(struct lvnc_owner *owner);
/* One iterate(0); healthy returns0, native sticky failure<0. No credit=no dequeue.
 * Only wrapper's phase+actual native status checks may then answer a Ping. */
int lvnc_step(struct lvnc_owner *owner, struct lvnc_status *status);
/*1=negotiated metadata ready,0=waiting,<0=error; never dispatch/dequeue/copy. */
int lvnc_format_status(struct lvnc_owner *owner, struct lvnc_format *format);
int lvnc_accept_format(struct lvnc_owner *owner, const struct lvnc_format *format);
int lvnc_arm_credit(struct lvnc_owner *owner, uint64_t request, uint64_t generation);
/* Copies canonical chunk to caller buffer only. Does not advance send cursor.
 * Until commit, caller may dispatch native/control and retry exact send. */
int lvnc_read_chunk(struct lvnc_owner *owner, uint64_t request, uint64_t generation,
                    uint32_t offset, void *destination, size_t capacity, uint32_t *count);
/* Call once only after successful whole LXFP record send. Lastcommit releases
 * sole Cowned slot. No further pixel API reads oldrequest after that. */
int lvnc_commit_chunk(struct lvnc_owner *owner, uint64_t request, uint64_t generation,
                      uint32_t offset, uint32_t count);
/* V2 NoFrame native fact:armed exactcredit, elapsed>=100ms fixed arm origin,
 * no dequeue/copy/queue delta/no full/staged/send; clearsarmed before receipt.
 * Wrapper schedules the100ms turn; Cdoes not guarantee a hard realtime bound.
 * Wrapper must not mint ACK or clear parentticket without this success. */
int lvnc_cancel_empty(struct lvnc_owner *owner, uint64_t request, uint64_t generation,
                      struct lvnc_empty *receipt);
/* Disable all processing once, destroy stream/leave loop, preserve errors.
 * Then disconnect/destroy in exact order or exit the freshhelper. */
int lvnc_stop(struct lvnc_owner *owner, struct lvnc_status *status);
void lvnc_disconnect(struct lvnc_owner *owner);
void lvnc_destroy(struct lvnc_owner *owner);
#endif
