/* Opt-in C8f client diagnostic; qualification is recorded separately.
 * Included only by native-init.c. No product library/frame IPC registration.
 * Public PipeWire0.3.48 API. Fixed one-plane BGRx32x24 at30fps.
 */
#include <inttypes.h>
#define C8F_WIDTH 32u
#define C8F_HEIGHT 24u
#define C8F_STRIDE (C8F_WIDTH * 4u)
#define C8F_BYTES (C8F_STRIDE * C8F_HEIGHT)

static void stream_fail_at(struct lanvox_native_init *o, int error, unsigned line)
{
    if (!o->stream_error) {
        int saved_errno = errno;
        o->stream_error = error > 0 ? error : EIO;
        (void)fprintf(stderr, "lanvox-input-error line=%u errno=%d\n", line, o->stream_error);
        errno = saved_errno;
    }
    if (o->credit_required)
        o->credit_armed = false;
}
#define stream_fail(owner, error) stream_fail_at((owner), (error), (unsigned)__LINE__)

struct lanvox_native_init *lanvox_native_init_create_stream(const char *marker,
                                                           uint64_t operation)
{
    if (!marker || !operation)
        return NULL;
    for (unsigned i = 0; i < 32; ++i)
        if (!((marker[i] >= '0' && marker[i] <= '9') ||
              (marker[i] >= 'a' && marker[i] <= 'f')))
            return NULL;
    if (marker[32] != '\0')
        return NULL;
    struct lanvox_native_init *o = create_profile(true);
    if (!o)
        return NULL;
    char operation_text[21], pid_text[21];
    int n = snprintf(operation_text, sizeof(operation_text), "%" PRIu64, operation);
    int p = snprintf(pid_text, sizeof(pid_text), "%ld", (long)getpid());
    if (n <= 0 || (size_t)n >= sizeof(operation_text) ||
        p <= 0 || (size_t)p >= sizeof(pid_text))
        goto fail;
    /* Preallocate BOTH property sets while no raw FD has transferred. PID is
     * self-report for private fixture correlation, never kill/wait authority.
     * Kernel SEC_PID remains that of the original portal connector. */
    o->stream_core_properties = pw_properties_new(
        PW_KEY_PROTOCOL, "PipeWire:Protocol:Native",
        "lanvox.fixture.marker", marker,
        "lanvox.qualification.operation", operation_text,
        PW_KEY_APP_PROCESS_ID, pid_text, NULL);
    o->stream_node_properties = pw_properties_new(
        PW_KEY_NODE_NAME, "lanvox-c8f-input",
        PW_KEY_MEDIA_TYPE, "Video", PW_KEY_MEDIA_CATEGORY, "Capture",
        PW_KEY_MEDIA_ROLE, "Screen",
        "lanvox.fixture.marker", marker,
        "lanvox.qualification.operation", operation_text,
        PW_KEY_APP_PROCESS_ID, pid_text, NULL);
    if (!o->stream_core_properties || !o->stream_node_properties)
        goto fail;
    return o;
fail:
    lanvox_native_init_destroy(o);
    return NULL;
}

/* C8g opt-in credit mode. No parallel/cross-thread calls allowed. */
static bool credit_thread_ok(const struct lanvox_native_init *o)
{
    return !o->credit_required || o->credit_thread == syscall(SYS_gettid);
}

struct lanvox_native_init *lanvox_native_init_create_credit_stream(const char *marker,
                                                                  uint64_t operation)
{
    struct lanvox_native_init *o = lanvox_native_init_create_stream(marker, operation);
    if (!o)
        return NULL;
    long thread = syscall(SYS_gettid);
    if (thread <= 0) {
        lanvox_native_init_destroy(o);
        return NULL;
    }
    /* The opaque owner is not exposed until this immutable mode is fixed.
     * No pw_stream or callbacks exist yet; ordinary create_stream stays default. */
    o->credit_thread = thread;
    o->credit_required = true;
    return o;
}

static void stream_core_error(void *data, uint32_t id, int seq, int res,
                              const char *message)
{
    (void)id; (void)seq; (void)message;
    stream_fail(data, res < 0 && res != INT_MIN ? -res : EIO);
}
static const struct pw_core_events stream_core_events = {
    PW_VERSION_CORE_EVENTS, .error = stream_core_error,
};
static void input_state(void *data, enum pw_stream_state old,
                        enum pw_stream_state state, const char *message)
{
    struct lanvox_native_init *o = data;
    (void)old; (void)message;
    if (!o->stopping && (state == PW_STREAM_STATE_ERROR ||
                        state == PW_STREAM_STATE_UNCONNECTED))
        stream_fail(o, EIO);
}
static void input_format(void *data, uint32_t id, const struct spa_pod *param)
{
    struct lanvox_native_init *o = data;
    if (id != SPA_PARAM_Format || o->stopping)
        return;
    bool had_format = o->format_ok;
    o->format_ok = false;
    o->slot_full = false;
    if (o->credit_required) {
        o->credit_armed = false;
        /* First subset has no resize/replacement. Losing/replacing a negotiated
         * format is terminal even if a later parameter could look identical. */
        if (had_format) {
            stream_fail(o, EPROTO);
            return;
        }
    }
    if (!param) {
        if (had_format)
            stream_fail(o, EPROTO);
        return;
    }
    uint32_t media, subtype;
    struct spa_video_info_raw info = { 0 };
    if (spa_format_parse(param, &media, &subtype) < 0 ||
        media != SPA_MEDIA_TYPE_video || subtype != SPA_MEDIA_SUBTYPE_raw ||
        spa_format_video_raw_parse(param, &info) < 0 ||
        info.format != SPA_VIDEO_FORMAT_BGRx || info.size.width != C8F_WIDTH ||
        info.size.height != C8F_HEIGHT || info.framerate.num != 30 ||
        info.framerate.denom != 1 || info.views > 1 ||
        info.interlace_mode != SPA_VIDEO_INTERLACE_MODE_PROGRESSIVE ||
        info.multiview_mode != 0 || info.multiview_flags != 0 ||
        spa_pod_find_prop(param, NULL, SPA_FORMAT_VIDEO_modifier) != NULL) {
        stream_fail(o, ENOTSUP);
        return;
    }
    unsigned char storage[512];
    struct spa_pod_builder b = SPA_POD_BUILDER_INIT(storage, sizeof(storage));
    const struct spa_pod *params[1];
    params[0] = spa_pod_builder_add_object(&b, SPA_TYPE_OBJECT_ParamBuffers,
        SPA_PARAM_Buffers,
        SPA_PARAM_BUFFERS_buffers, SPA_POD_CHOICE_RANGE_Int(4, 2, 4),
        SPA_PARAM_BUFFERS_blocks, SPA_POD_Int(1),
        SPA_PARAM_BUFFERS_size, SPA_POD_Int(C8F_BYTES),
        SPA_PARAM_BUFFERS_stride, SPA_POD_Int(C8F_STRIDE),
        SPA_PARAM_BUFFERS_dataType, SPA_POD_CHOICE_FLAGS_Int(
            (1u << SPA_DATA_MemFd) | (1u << SPA_DATA_MemPtr)));
    if (!params[0] || pw_stream_update_params(o->stream, params, 1) < 0) {
        stream_fail(o, EIO);
        return;
    }
    o->format_ok = true;
}

static void input_process(void *data)
{
    struct lanvox_native_init *o = data;
    /* Credit gates the actual dequeue, not just publication/take. The same
     * creating-thread function handles both native callback and explicit arm. */
    if (o->credit_required && (!o->credit_armed || !o->format_ok ||
        o->stream_error || o->stopping || o->quiesced))
        return;
    if (o->credit_required)
        errno = 0;
    struct pw_buffer *borrowed = pw_stream_dequeue_buffer(o->stream);
    if (!borrowed) {
        /* Frozen 0.3.48 pop_queue sets EPIPE for an EMPTY input ring. This
         * local dequeue result is not suppression of a core/stream EPIPE.
         * Every other NULL error is terminal; no buffer was borrowed. */
        if (o->credit_required && errno != EPIPE)
            stream_fail(o, errno > 0 ? errno : EIO);
        return;
    }
    if (o->credit_required)
        o->credit_armed = false;
    ++o->dequeued;
    struct spa_buffer *buffer = borrowed->buffer;
    struct spa_data *d = NULL;
    bool valid = o->format_ok && !o->stream_error && !o->stopping && !o->quiesced;
    if (!buffer || buffer->n_datas != 1 || !buffer->datas)
        valid = false;
    else
        d = &buffer->datas[0];
    if (valid && (!d->data || !d->chunk ||
        (d->type != SPA_DATA_MemFd && d->type != SPA_DATA_MemPtr) ||
        !(d->flags & SPA_DATA_FLAG_READABLE) ||
        (d->flags & ~(SPA_DATA_FLAG_READABLE | SPA_DATA_FLAG_WRITABLE)) ||
        !d->maxsize || d->maxsize > 1024u * 1024u ||
        d->chunk->flags != 0 || d->chunk->stride < (int32_t)C8F_STRIDE ||
        d->chunk->stride > 4096 || d->chunk->offset >= d->maxsize))
        valid = false;
    if (valid) {
        uint64_t footprint = (uint64_t)(C8F_HEIGHT - 1u) *
            (uint32_t)d->chunk->stride + C8F_STRIDE;
        /* Reject wrapping chunks. d->data already accounts for mapoffset;
         * only chunk offset belongs here. No modulo/clamping/DMA mapping. */
        if (footprint > d->chunk->size ||
            d->chunk->size > d->maxsize - d->chunk->offset)
            valid = false;
    }
    if (valid && !o->slot_full) {
        const unsigned char *source = (const unsigned char *)d->data + d->chunk->offset;
        for (unsigned row = 0; row < C8F_HEIGHT; ++row)
            memcpy(o->pixels + row * C8F_STRIDE,
                   source + (size_t)row * (uint32_t)d->chunk->stride, C8F_STRIDE);
        o->slot_full = true;
        ++o->copied;
    } else if (valid) {
        ++o->full_drops;
    } else if (!o->stopping) {
        if (!o->stream_error) {
            int saved_errno = errno;
            (void)fprintf(stderr, "lanvox-input-buffer-reject format=%u error=%d stopping=%u quiesced=%u full=%u "
                "buffer=%u datas=%u array=%u data=%u mapped=%u chunk=%u type=%u flags=%u maxsize=%u "
                "chunk_flags=%u stride=%d offset=%u size=%u\n",
                (unsigned)o->format_ok, o->stream_error, (unsigned)o->stopping,
                (unsigned)o->quiesced, (unsigned)o->slot_full,
                (unsigned)(buffer != NULL), buffer ? (unsigned)buffer->n_datas : 0u,
                (unsigned)(buffer && buffer->datas), (unsigned)(d != NULL),
                (unsigned)(d && d->data), (unsigned)(d && d->chunk),
                d ? (unsigned)d->type : 0u, d ? (unsigned)d->flags : 0u,
                d ? (unsigned)d->maxsize : 0u,
                d && d->chunk ? (unsigned)d->chunk->flags : 0u,
                d && d->chunk ? (int)d->chunk->stride : 0,
                d && d->chunk ? (unsigned)d->chunk->offset : 0u,
                d && d->chunk ? (unsigned)d->chunk->size : 0u);
            errno = saved_errno;
        }
        stream_fail(o, EPROTO);
    }
    /* The sole epilogue after successful dequeue: exactly one queue attempt,
     * including rejection/full/cancel. Never retry a queue failure or retain
     * borrowed/data/chunk pointer in owner/caller/IPC. */
    if (pw_stream_queue_buffer(o->stream, borrowed) < 0) {
        ++o->queue_errors;
        o->slot_full = false;
        stream_fail(o, EIO);
    } else {
        ++o->queued;
    }
}
static const struct pw_stream_events input_events = {
    PW_VERSION_STREAM_EVENTS, .state_changed = input_state,
    .param_changed = input_format, .process = input_process,
};

int lanvox_native_stream_start(struct lanvox_native_init *o, uint32_t source_node)
{
    if (o && !credit_thread_ok(o))
        return -EPERM;
    if (!o || !o->stream_profile || !o->core || o->stream_started ||
        !o->stream_node_properties || !source_node || source_node == PW_ID_ANY)
        return -EINVAL;
    o->stream_started = true;
    pw_loop_enter(o->loop);
    o->loop_entered = true;
    if (pw_core_add_listener(o->core, &o->core_hook, &stream_core_events, o) < 0) {
        stream_fail(o, EIO);
        return -o->stream_error;
    }
    o->core_hook_added = true;
    struct pw_properties *properties = o->stream_node_properties;
    o->stream_node_properties = NULL;
    o->stream = pw_stream_new(o->core, "lanvox-c8f-input", properties);
    if (!o->stream) {
        stream_fail(o, ENOMEM);
        return -o->stream_error;
    }
    pw_stream_add_listener(o->stream, &o->stream_hook, &input_events, o);
    o->stream_hook_added = true;
    unsigned char storage[512];
    struct spa_pod_builder b = SPA_POD_BUILDER_INIT(storage, sizeof(storage));
    const struct spa_pod *params[1];
    params[0] = spa_pod_builder_add_object(&b, SPA_TYPE_OBJECT_Format, SPA_PARAM_EnumFormat,
        SPA_FORMAT_mediaType, SPA_POD_Id(SPA_MEDIA_TYPE_video),
        SPA_FORMAT_mediaSubtype, SPA_POD_Id(SPA_MEDIA_SUBTYPE_raw),
        SPA_FORMAT_VIDEO_format, SPA_POD_Id(SPA_VIDEO_FORMAT_BGRx),
        SPA_FORMAT_VIDEO_size, SPA_POD_Rectangle(&SPA_RECTANGLE(C8F_WIDTH, C8F_HEIGHT)),
        SPA_FORMAT_VIDEO_framerate, SPA_POD_Fraction(&SPA_FRACTION(30, 1)));
    if (!params[0] || pw_stream_connect(o->stream, PW_DIRECTION_INPUT, source_node,
        PW_STREAM_FLAG_MAP_BUFFERS | PW_STREAM_FLAG_DONT_RECONNECT,
        params, 1) < 0)
        stream_fail(o, EIO);
    return o->stream_error ? -o->stream_error : 0;
}

int lanvox_native_stream_step(struct lanvox_native_init *o)
{
    if (o && !credit_thread_ok(o))
        return -EPERM;
    if (!o || !o->stream || !o->loop_entered || o->stopping || o->quiesced)
        return -EINVAL;
    if (!o->stream_error && pw_loop_iterate(o->loop, 0) < 0)
        stream_fail(o, EIO);
    return o->stream_error ? -o->stream_error : 0;
}
static void stream_stats(struct lanvox_native_init *o,
                         struct lanvox_native_stream_stats *stats)
{
    if (!stats)
        return;
    *stats = (struct lanvox_native_stream_stats) {
        .dequeued = o->dequeued, .queued = o->queued, .queue_errors = o->queue_errors,
        .copied = o->copied, .full_drops = o->full_drops,
        .node_id = o->stream ? pw_stream_get_node_id(o->stream) : PW_ID_ANY,
        .format_ok = o->format_ok,
    };
}
/* Metadata only: never dispatches, dequeues, copies, consumes credit or takes
 * the owned slot. A true negotiated format is distinct from InputStarted. */
int lanvox_native_stream_credit_format_ready(struct lanvox_native_init *o,
                                             struct lanvox_native_stream_stats *stats)
{
    if (!o || !o->credit_required)
        return -EINVAL;
    if (!credit_thread_ok(o))
        return -EPERM;
    if (!o->stream || !o->loop_entered || o->stopping || o->quiesced)
        return -EINVAL;
    stream_stats(o, stats);
    if (o->stream_error)
        return -o->stream_error;
    return o->format_ok ? 1 : 0;
}

int lanvox_native_stream_arm_credit(struct lanvox_native_init *o)
{
    if (!o || !o->credit_required)
        return -EINVAL;
    if (!credit_thread_ok(o))
        return -EPERM;
    if (!o->stream || !o->loop_entered || o->stopping || o->quiesced)
        return -EINVAL;
    if (o->stream_error)
        return -o->stream_error;
    if (!o->format_ok)
        return -EAGAIN;
    if (o->credit_armed || o->slot_full)
        return -EBUSY;
    o->credit_armed = true;
    /* 0.3.48 dequeue pops the stream's queued input ring without dispatch.
     * Consume an already delivered buffer through the SOLE process/queue path.
     * No buffer means this credit remains armed for a subsequent callback. */
    input_process(o);
    return o->stream_error ? -o->stream_error : 0;
}

int lanvox_native_stream_take(struct lanvox_native_init *o, void *pixels,
                             size_t capacity, struct lanvox_native_stream_stats *stats)
{
    if (o && !credit_thread_ok(o))
        return -EPERM;
    if (!o || !o->stream || o->stopping || o->quiesced || !pixels || capacity < C8F_BYTES)
        return -EINVAL;
    stream_stats(o, stats);
    if (o->stream_error)
        return -o->stream_error;
    if (!o->slot_full)
        return 0;
    memcpy(pixels, o->pixels, C8F_BYTES);
    o->slot_full = false;
    return 1;
}
/* Once after two actual verified frame copies and before the parent requests
 * orderly server shutdown. No native dispatch after this acknowledgement:
 * helper waits only on its bounded private command channel. No error reset,
 * disconnect, core-hook removal or success fabrication. Final stop still owns
 * the one teardown. Abnormal peer loss BEFORE this barrier remains sticky. */
int lanvox_native_stream_quiesce(struct lanvox_native_init *o,
                                struct lanvox_native_stream_stats *stats)
{
    if (o && !credit_thread_ok(o))
        return -EPERM;
    if (!o || !o->stream_profile || !o->stream || !o->loop_entered ||
        o->stopping || o->quiesced)
        return -EINVAL;
    if (o->stream_error)
        return -o->stream_error;
    if (o->credit_required && (o->credit_armed || o->slot_full))
        return -EBUSY;
    if (o->dequeued != o->queued + o->queue_errors || o->queue_errors) {
        stream_fail(o, EIO);
        return -o->stream_error;
    }
    o->quiesced = true;
    o->slot_full = false;
    if (o->stream_hook_added) {
        spa_hook_remove(&o->stream_hook);
        o->stream_hook_added = false;
    }
    stream_stats(o, stats);
    return 0;
}
int lanvox_native_stream_stop(struct lanvox_native_init *o,
                             struct lanvox_native_stream_stats *stats)
{
    if (o && !credit_thread_ok(o))
        return -EPERM;
    if (!o || !o->stream_profile || !o->stream_started || o->stopping)
        return -EINVAL;
    o->stopping = true;
    o->credit_armed = false;
    o->slot_full = false;
    if (o->stream_hook_added) {
        spa_hook_remove(&o->stream_hook);
        o->stream_hook_added = false;
    }
    stream_stats(o, stats);
    if (o->stream) {
        if (pw_stream_disconnect(o->stream) < 0)
            stream_fail(o, EIO);
        pw_stream_destroy(o->stream);
        o->stream = NULL;
    }
    if (o->loop_entered) {
        pw_loop_leave(o->loop);
        o->loop_entered = false;
    }
    if (o->dequeued != o->queued + o->queue_errors || o->queue_errors)
        stream_fail(o, EIO);
    return o->stream_error ? -o->stream_error : 0;
}
