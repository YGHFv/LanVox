/* Standalone opt-in native capture helper; Linux product capture remains disabled. */
#define _GNU_SOURCE
#include "native-capture.h"
#include <pipewire/pipewire.h>
#include <pipewire/loop.h>
#include <pipewire/global.h>
#include <pipewire/impl-module.h>
#include <spa/param/video/format-utils.h>
#include <errno.h>
#include <stdbool.h>
#include <stdlib.h>
#include <stdio.h>
#include <string.h>
#include <limits.h>
#include <unistd.h>
#include <fcntl.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <time.h>

_Static_assert(sizeof(struct lvnc_config) == 32, "config ABI");
_Static_assert(_Alignof(struct lvnc_config) == 8, "config alignment");
_Static_assert(offsetof(struct lvnc_config, operation) == 8, "config operation");
_Static_assert(offsetof(struct lvnc_config, epoch) == 16, "config epoch");
_Static_assert(offsetof(struct lvnc_config, reserved) == 24, "config reserved");
_Static_assert(sizeof(struct lvnc_format) == 40, "format ABI");
_Static_assert(_Alignof(struct lvnc_format) == 8, "format alignment");
_Static_assert(offsetof(struct lvnc_format, generation) == 32, "format generation");
_Static_assert(sizeof(struct lvnc_status) == 64, "status ABI");
_Static_assert(_Alignof(struct lvnc_status) == 8, "status alignment");
_Static_assert(offsetof(struct lvnc_status, phase) == 48, "status phase");
_Static_assert(sizeof(struct lvnc_empty) == 40, "empty ABI");
_Static_assert(_Alignof(struct lvnc_empty) == 8, "empty alignment");
_Static_assert(offsetof(struct lvnc_empty, errors) == 32, "empty errors");

static const char fixed_config[] =
    "# LanVox private production CPU capture client profile v1.\n"
    "context.properties = {\n"
    "    lanvox.capture.profile = cpu-v1\n"
    "    core.daemon = false\n"
    "    support.dbus = false\n"
    "    mem.allow-mlock = false\n"
    "    log.level = 0\n"
    "}\n"
    "context.spa-libs = { support.* = support/libspa-support }\n"
    "context.modules = [\n"
    "    { name = libpipewire-module-protocol-native }\n"
    "    { name = libpipewire-module-client-node }\n"
    "]\n"
    "context.objects = []\n"
    "context.exec = []\n";

struct lvnc_owner {
    struct pw_loop *loop;
    struct pw_context *context;
    struct pw_core *core;
    struct pw_stream *stream;
    struct pw_properties *core_props, *node_props;
    struct spa_hook core_hook, stream_hook;
    bool core_hook_added, stream_hook_added, entered, transferred, started;
    bool negotiated, accepted, armed, full, staged, stopping, stopped;
    long thread;
    int error;
    enum pw_stream_state state;
    struct lvnc_config config;
    struct lvnc_format format;
    unsigned char *pixels;
    uint64_t request, last_request;
    uint64_t dequeued, queued, queue_errors, copied;
    uint64_t baseline_dequeued, baseline_queued, baseline_copied;
    struct timespec armed_at;
    uint32_t sent_offset, staged_count;
};

/* Fixed0.3.48 stream_connect formats target_id with %d. Reject its high-bit
 * range rather than let the unsigned capability ID become a negative target. */
static bool node_valid(uint32_t id) { return id != 0 && id <= INT_MAX; }
static bool same_thread(const struct lvnc_owner *o) {
    return o && o->thread == syscall(SYS_gettid);
}
static int fail(struct lvnc_owner *o, int error) {
    if (!o->error)
        o->error = error > 0 ? error : EIO;
    o->armed = false;
    return -o->error;
}
static int checked_owner(struct lvnc_owner *o) {
    if (!o)
        return -EINVAL;
    if (!same_thread(o))
        return -EPERM;
    return 0;
}
static bool healthy(const struct lvnc_owner *o) {
    return !o->error && !o->stopping && !o->stopped && o->core && o->stream &&
        o->entered && o->state >= PW_STREAM_STATE_PAUSED;
}
static bool healthy_format(const struct lvnc_owner *o) {
    return healthy(o) && o->negotiated && o->accepted;
}
static void status_of(struct lvnc_owner *o, struct lvnc_status *s) {
    *s = (struct lvnc_status) {
        .dequeued = o->dequeued, .queued = o->queued,
        .queue_errors = o->queue_errors, .copied = o->copied,
        .request = o->request, .generation = o->format.generation,
        .phase = o->stopped ? 4u : o->error ? 3u : o->full ? 2u : o->armed ? 1u : 0u,
        .input_node = o->stream ? pw_stream_get_node_id(o->stream) : PW_ID_ANY,
        .stream_state = (uint32_t)o->state, .error = (uint32_t)o->error,
    };
}

/* Root-owned ancestors are essential: post-load module checks alone happen
 * too late to prevent a context.exec or untrusted module from being loaded. */
static int trusted_directory(int parent, const char *name) {
    int fd = openat(parent, name, O_RDONLY | O_DIRECTORY | O_CLOEXEC | O_NOFOLLOW);
    if (fd < 0)
        return -1;
    struct stat st;
    if (fstat(fd, &st) < 0 || !S_ISDIR(st.st_mode) || st.st_uid != 0 ||
        (st.st_mode & (S_IWGRP | S_IWOTH)) != 0) {
        close(fd);
        errno = EPERM;
        return -1;
    }
    return fd;
}
static bool absent_at(int dir, const char *name) {
    struct stat st;
    if (fstatat(dir, name, &st, AT_SYMLINK_NOFOLLOW) == 0)
        return false;
    return errno == ENOENT;
}
static int profile_preflight(void) {
    const char *forbidden[] = {
        "PIPEWIRE_CONFIG_PREFIX", "PIPEWIRE_CONFIG_NAME", "PIPEWIRE_CONFIG_DIR",
        "PIPEWIRE_NODE", "PIPEWIRE_AUTOCONNECT", "PIPEWIRE_MODULE_DIR",
        "SPA_PLUGIN_DIR", "SPA_SUPPORT_LIB", "PIPEWIRE_CORE", "PIPEWIRE_NO_CONFIG",
        "PIPEWIRE_DAEMON", "PIPEWIRE_REMOTE", "PIPEWIRE_DEBUG",
        "PIPEWIRE_LATENCY", "PIPEWIRE_RATE", "PIPEWIRE_QUANTUM",
        "PIPEWIRE_LOG", "PIPEWIRE_LOG_LINE", "PIPEWIRE_LOG_SYSTEMD",
        "LD_PRELOAD", "LD_LIBRARY_PATH", "LD_AUDIT", NULL
    };
    for (unsigned i = 0; forbidden[i]; ++i)
        if (getenv(forbidden[i]) != NULL)
            return -EPERM;
    int root = trusted_directory(AT_FDCWD, "/");
    if (root < 0)
        return -errno;
    const char *parts[] = { "usr", "share", "lanvox", "pipewire", NULL };
    for (unsigned i = 0; parts[i]; ++i) {
        int next = trusted_directory(root, parts[i]);
        int saved = errno;
        close(root);
        if (next < 0)
            return -saved;
        root = next;
    }
    if (!absent_at(root, LVNC_CONFIG_NAME ".d") || !absent_at(root, "client.conf")) {
        close(root);
        return -EPERM;
    }
    int fd = openat(root, LVNC_CONFIG_NAME, O_RDONLY | O_CLOEXEC | O_NOFOLLOW);
    int saved = errno;
    close(root);
    if (fd < 0)
        return -saved;
    struct stat st;
    char bytes[sizeof(fixed_config)];
    size_t offset = 0;
    int result = -EPERM;
    if (fstat(fd, &st) < 0 || !S_ISREG(st.st_mode) || st.st_uid != 0 ||
        st.st_nlink != 1 || (st.st_mode & (S_IWGRP | S_IWOTH)) != 0 ||
        st.st_size != (off_t)(sizeof(fixed_config) - 1u))
        goto done;
    while (offset < sizeof(fixed_config)) {
        ssize_t n = read(fd, bytes + offset, sizeof(fixed_config) - offset);
        if (n < 0 && errno == EINTR)
            continue;
        if (n < 0) { result = -errno; goto done; }
        if (n == 0)
            break;
        offset += (size_t)n;
    }
    if (offset == sizeof(fixed_config) - 1u &&
        memcmp(bytes, fixed_config, sizeof(fixed_config) - 1u) == 0)
        result = 0;
done:
    close(fd);
    return result;
}
static int inspect_module(void *data, struct pw_global *global) {
    if (!pw_global_is_type(global, PW_TYPE_INTERFACE_Module))
        return 0;
    unsigned *seen = data;
    const struct pw_module_info *info = pw_impl_module_get_info(pw_global_get_object(global));
    unsigned bit = info && info->name && strcmp(info->name,
        "libpipewire-module-protocol-native") == 0 ? 1u :
        info && info->name && strcmp(info->name,
        "libpipewire-module-client-node") == 0 ? 2u : 0u;
    if (!bit || (*seen & bit))
        return -EINVAL;
    *seen |= bit;
    return 0;
}
struct lvnc_owner *lvnc_create(const struct lvnc_config *config) {
    if (!config || config->abi != LVNC_ABI || !node_valid(config->source_node) ||
        !config->operation || !config->epoch || config->reserved[0] || config->reserved[1]) {
        errno = EINVAL;
        return NULL;
    }
    int preflight = profile_preflight();
    if (preflight < 0) { errno = -preflight; return NULL; }
    struct lvnc_owner *o = calloc(1, sizeof(*o));
    if (!o)
        return NULL;
    o->config = *config;
    o->thread = syscall(SYS_gettid);
    o->state = PW_STREAM_STATE_UNCONNECTED;
    if (o->thread <= 0) { free(o); errno = EIO; return NULL; }
    o->pixels = malloc(LVNC_MAX_FRAME_BYTES);
    if (!o->pixels) { free(o); return NULL; }
    pw_init(NULL, NULL);
    o->loop = pw_loop_new(NULL);
    if (!o->loop)
        goto error;
    struct pw_properties *props = pw_properties_new(
        "config.prefix", LVNC_CONFIG_PREFIX, "config.name", LVNC_CONFIG_NAME, NULL);
    if (!props)
        goto error;
    o->context = pw_context_new(o->loop, props, 0); /* context consumes props */
    if (!o->context)
        goto error;
    const struct pw_properties *actual = pw_context_get_properties(o->context);
    const char *prefix = pw_properties_get(actual, "config.prefix");
    const char *name = pw_properties_get(actual, "config.name");
    const char *profile = pw_properties_get(actual, "lanvox.capture.profile");
    const char *daemon = pw_properties_get(actual, "core.daemon");
    const char *dbus = pw_properties_get(actual, "support.dbus");
    unsigned seen = 0;
    if (!prefix || strcmp(prefix, LVNC_CONFIG_PREFIX) != 0 ||
        !name || strcmp(name, LVNC_CONFIG_NAME) != 0 ||
        !profile || strcmp(profile, "cpu-v1") != 0 ||
        !daemon || strcmp(daemon, "false") != 0 || !dbus || strcmp(dbus, "false") != 0 ||
        pw_context_for_each_global(o->context, inspect_module, &seen) < 0 || seen != 3u)
        goto error;
    pid_t process_id = getpid();
    if (process_id <= 0)
        goto error;
    char operation[21], epoch[21], source[11], process[21];
    int a = snprintf(operation, sizeof(operation), "%llu", (unsigned long long)config->operation);
    int b = snprintf(epoch, sizeof(epoch), "%llu", (unsigned long long)config->epoch);
    int c = snprintf(source, sizeof(source), "%u", config->source_node);
    int d = snprintf(process, sizeof(process), "%ld", (long)process_id);
    if (a <= 0 || (size_t)a >= sizeof(operation) || b <= 0 || (size_t)b >= sizeof(epoch) ||
        c <= 0 || (size_t)c >= sizeof(source) || d <= 0 || (size_t)d >= sizeof(process))
        goto error;
    o->core_props = pw_properties_new(PW_KEY_PROTOCOL, "PipeWire:Protocol:Native", NULL);
    o->node_props = pw_properties_new(PW_KEY_NODE_NAME, "lanvox-capture",
        PW_KEY_MEDIA_TYPE, "Video", PW_KEY_MEDIA_CATEGORY, "Capture", PW_KEY_MEDIA_ROLE, "Screen",
        PW_KEY_NODE_TARGET, source, PW_KEY_NODE_AUTOCONNECT, "true",
        PW_KEY_NODE_DONT_RECONNECT, "true", "lanvox.capture.operation", operation,
        "lanvox.capture.epoch", epoch,
        /* Stream node properties do not inherit the core's process metadata.
         * Real self PID is correlation only, never import/kill/wait authority. */
        PW_KEY_APP_PROCESS_ID, process, NULL);
    if (!o->core_props || !o->node_props)
        goto error;
    return o;
error:
    lvnc_destroy(o);
    errno = EIO;
    return NULL;
}
void lvnc_connect_fd(struct lvnc_owner *o, int rawfd) {
    if (!same_thread(o) || !o->context || o->transferred || rawfd < 0 || !o->core_props)
        _exit(101);
    o->transferred = true;
    struct pw_properties *props = o->core_props;
    o->core_props = NULL;
    o->core = pw_context_connect_fd(o->context, rawfd, props, 0);
    /* Irreversible transfer: rawfd is NEVER touched again, including NULL. */
    if (!o->core)
        _exit(102);
}
static void core_error(void *data, uint32_t id, int seq, int res, const char *message) {
    (void)id; (void)seq; (void)message;
    struct lvnc_owner *o = data;
    if (!same_thread(o))
        _exit(103);
    fail(o, res < 0 && res != INT_MIN ? -res : EIO);
}
static void state_changed(void *data, enum pw_stream_state old,
                           enum pw_stream_state state, const char *message) {
    (void)old; (void)message;
    struct lvnc_owner *o = data;
    if (!same_thread(o))
        _exit(103);
    o->state = state;
    if (!o->stopping && (state == PW_STREAM_STATE_ERROR || state == PW_STREAM_STATE_UNCONNECTED))
        fail(o, EIO);
}
static bool multiply(uint64_t a, uint64_t b, uint64_t *product) {
    if (b && a > UINT64_MAX / b)
        return false;
    *product = a * b;
    return *product <= SIZE_MAX;
}
static bool checked_layout(struct spa_video_info_raw *info, struct lvnc_format *f) {
    if (!info->size.width || !info->size.height || info->size.width > LVNC_MAX_DIMENSION ||
        info->size.height > LVNC_MAX_DIMENSION || info->views > 1 ||
        info->interlace_mode != SPA_VIDEO_INTERLACE_MODE_PROGRESSIVE ||
        info->multiview_mode != 0 || info->multiview_flags != 0 || !info->framerate.denom ||
        (uint64_t)info->framerate.num > 240ull * info->framerate.denom)
        return false;
    uint64_t pixels, bytes, stride;
    if (!multiply(info->size.width, info->size.height, &pixels) ||
        !multiply(pixels, 4, &bytes) || !multiply(info->size.width, 4, &stride) ||
        pixels > LVNC_MAX_PIXELS || bytes > LVNC_MAX_FRAME_BYTES || stride > UINT32_MAX)
        return false;
    uint32_t format = info->format == SPA_VIDEO_FORMAT_BGRx ? 1u :
                      info->format == SPA_VIDEO_FORMAT_RGBx ? 2u : 0u;
    if (!format)
        return false;
    f->width = info->size.width; f->height = info->size.height;
    f->stride = (uint32_t)stride; f->bytes = (uint32_t)bytes;
    f->format = format; f->generation = 1;
    return true;
}
static void format_changed(void *data, uint32_t id, const struct spa_pod *param) {
    struct lvnc_owner *o = data;
    if (!same_thread(o))
        _exit(103);
    if (id != SPA_PARAM_Format || o->stopping)
        return;
    /* Never realloc/free/replace owned storage, even with full/staged pixels. */
    if (o->negotiated) { fail(o, ENOTSUP); return; }
    if (!param)
        return;
    uint32_t media, subtype;
    struct spa_video_info_raw info = { 0 };
    struct lvnc_format format = { 0 };
    if (spa_format_parse(param, &media, &subtype) < 0 || media != SPA_MEDIA_TYPE_video ||
        subtype != SPA_MEDIA_SUBTYPE_raw || spa_format_video_raw_parse(param, &info) < 0 ||
        spa_pod_find_prop(param, NULL, SPA_FORMAT_VIDEO_modifier) != NULL ||
        !checked_layout(&info, &format)) {
        fail(o, ENOTSUP);
        return;
    }
    unsigned char storage[512];
    struct spa_pod_builder b = SPA_POD_BUILDER_INIT(storage, sizeof(storage));
    const struct spa_pod *params[1];
    params[0] = spa_pod_builder_add_object(&b, SPA_TYPE_OBJECT_ParamBuffers, SPA_PARAM_Buffers,
        SPA_PARAM_BUFFERS_buffers, SPA_POD_CHOICE_RANGE_Int(4, 2, 4),
        SPA_PARAM_BUFFERS_blocks, SPA_POD_Int(1),
        SPA_PARAM_BUFFERS_size, SPA_POD_Int((int32_t)format.bytes),
        SPA_PARAM_BUFFERS_stride, SPA_POD_Int((int32_t)format.stride),
        SPA_PARAM_BUFFERS_dataType, SPA_POD_CHOICE_FLAGS_Int(
            (1u << SPA_DATA_MemFd) | (1u << SPA_DATA_MemPtr)));
    if (!params[0] || pw_stream_update_params(o->stream, params, 1) < 0) {
        fail(o, EIO);
        return;
    }
    format.source_node = o->config.source_node;
    format.input_node = pw_stream_get_node_id(o->stream);
    o->format = format;
    o->negotiated = true;
}
static bool increment(uint64_t *value) {
    if (*value == UINT64_MAX)
        return false;
    ++*value;
    return true;
}
static void process(void *data) {
    struct lvnc_owner *o = data;
    if (!same_thread(o))
        _exit(103);
    if (!o->armed || !healthy_format(o) || o->full || o->staged)
        return;
    errno = 0;
    struct pw_buffer *borrowed = pw_stream_dequeue_buffer(o->stream);
    if (!borrowed) {
        if (errno != EPIPE)
            fail(o, errno > 0 ? errno : EIO);
        return;
    }
    o->armed = false;
    bool valid = increment(&o->dequeued);
    struct spa_buffer *buffer = borrowed->buffer;
    struct spa_data *d = NULL;
    if (!buffer || buffer->n_datas != 1 || !buffer->datas)
        valid = false;
    else
        d = &buffer->datas[0];
    if (valid && (!d->data || !d->chunk ||
        (d->type != SPA_DATA_MemFd && d->type != SPA_DATA_MemPtr) ||
        !(d->flags & SPA_DATA_FLAG_READABLE) ||
        (d->flags & ~(SPA_DATA_FLAG_READABLE | SPA_DATA_FLAG_WRITABLE)) ||
        !d->maxsize || d->maxsize > LVNC_MAX_PLANE_BYTES ||
        d->chunk->flags != 0 || d->chunk->stride < (int32_t)o->format.stride ||
        d->chunk->stride > (int32_t)LVNC_MAX_SOURCE_STRIDE || d->chunk->offset >= d->maxsize))
        valid = false;
    if (valid) {
        uint64_t stride = (uint32_t)d->chunk->stride;
        uint64_t last_row, footprint;
        if (!multiply(o->format.height - 1u, stride, &last_row) ||
            last_row > UINT64_MAX - o->format.stride) {
            valid = false;
            footprint = UINT64_MAX;
        } else {
            footprint = last_row + o->format.stride;
        }
        if (footprint > LVNC_MAX_PLANE_BYTES || footprint > SIZE_MAX ||
            footprint > d->chunk->size || d->chunk->size > d->maxsize - d->chunk->offset)
            valid = false;
    }
    if (valid) {
        const unsigned char *source = (const unsigned char *)d->data + d->chunk->offset;
        for (uint32_t row = 0; row < o->format.height; ++row)
            memcpy(o->pixels + (size_t)row * o->format.stride,
                   source + (size_t)row * (uint32_t)d->chunk->stride, o->format.stride);
    }
    /* The only queue epilogue after every successful dequeue, even on error.
     * No borrowed/data/chunk pointer retained across return or socket work. */
    int queued = pw_stream_queue_buffer(o->stream, borrowed);
    if (queued < 0) {
        (void)increment(&o->queue_errors);
        fail(o, EIO);
    } else if (!increment(&o->queued)) {
        fail(o, EOVERFLOW);
    }
    if (!valid) { fail(o, EPROTO); return; }
    if (o->error)
        return;
    if (!increment(&o->copied)) { fail(o, EOVERFLOW); return; }
    o->sent_offset = 0;
    o->full = true;
}
static const struct pw_core_events core_events = { PW_VERSION_CORE_EVENTS, .error = core_error };
static const struct pw_stream_events stream_events = {
    PW_VERSION_STREAM_EVENTS, .state_changed = state_changed,
    .param_changed = format_changed, .process = process,
};
int lvnc_start(struct lvnc_owner *o) {
    int check = checked_owner(o);
    if (check < 0)
        return check;
    if (!o->core || o->started || !o->node_props || o->error)
        return -EINVAL;
    o->started = true;
    pw_loop_enter(o->loop);
    o->entered = true;
    if (pw_core_add_listener(o->core, &o->core_hook, &core_events, o) < 0)
        return fail(o, EIO);
    o->core_hook_added = true;
    struct pw_properties *props = o->node_props;
    o->node_props = NULL;
    o->stream = pw_stream_new(o->core, "LanVox capture", props);
    if (!o->stream)
        return fail(o, ENOMEM);
    pw_stream_add_listener(o->stream, &o->stream_hook, &stream_events, o);
    o->stream_hook_added = true;
    unsigned char storage[1024];
    struct spa_pod_builder b = SPA_POD_BUILDER_INIT(storage, sizeof(storage));
    const struct spa_pod *params[1];
    params[0] = spa_pod_builder_add_object(&b, SPA_TYPE_OBJECT_Format, SPA_PARAM_EnumFormat,
        SPA_FORMAT_mediaType, SPA_POD_Id(SPA_MEDIA_TYPE_video),
        SPA_FORMAT_mediaSubtype, SPA_POD_Id(SPA_MEDIA_SUBTYPE_raw),
        SPA_FORMAT_VIDEO_format, SPA_POD_CHOICE_ENUM_Id(3, SPA_VIDEO_FORMAT_BGRx,
            SPA_VIDEO_FORMAT_BGRx, SPA_VIDEO_FORMAT_RGBx),
        SPA_FORMAT_VIDEO_size, SPA_POD_CHOICE_RANGE_Rectangle(
            &SPA_RECTANGLE(1280, 720), &SPA_RECTANGLE(1, 1),
            &SPA_RECTANGLE(LVNC_MAX_DIMENSION, LVNC_MAX_DIMENSION)),
        SPA_FORMAT_VIDEO_framerate, SPA_POD_CHOICE_RANGE_Fraction(
            &SPA_FRACTION(0, 1), &SPA_FRACTION(0, 1), &SPA_FRACTION(240, 1)));
    if (!params[0] || pw_stream_connect(o->stream, PW_DIRECTION_INPUT, o->config.source_node,
        PW_STREAM_FLAG_MAP_BUFFERS | PW_STREAM_FLAG_AUTOCONNECT | PW_STREAM_FLAG_DONT_RECONNECT,
        params, 1) < 0)
        return fail(o, EIO);
    return o->error ? -o->error : 0;
}
int lvnc_step(struct lvnc_owner *o, struct lvnc_status *s) {
    int check = checked_owner(o);
    if (check < 0 || !s)
        return check < 0 ? check : -EINVAL;
    if (!o->started || !o->entered || o->stopping || o->stopped)
        return -EINVAL;
    if (!o->error && pw_loop_iterate(o->loop, 0) < 0)
        fail(o, EIO);
    status_of(o, s);
    return o->error ? -o->error : 0;
}
int lvnc_format_status(struct lvnc_owner *o, struct lvnc_format *format) {
    int check = checked_owner(o);
    if (check < 0 || !format)
        return check < 0 ? check : -EINVAL;
    memset(format, 0, sizeof(*format));
    if (o->error)
        return -o->error;
    if (!o->negotiated)
        return 0;
    uint32_t input = o->stream ? pw_stream_get_node_id(o->stream) : PW_ID_ANY;
    if (!node_valid(input))
        return 0;
    if (input == o->config.source_node)
        return fail(o, EPROTO);
    if (node_valid(o->format.input_node) && o->format.input_node != input)
        return fail(o, EPROTO);
    o->format.input_node = input;
    *format = o->format;
    return 1;
}
int lvnc_accept_format(struct lvnc_owner *o, const struct lvnc_format *format) {
    int check = checked_owner(o);
    if (check < 0 || !format)
        return check < 0 ? check : -EINVAL;
    struct lvnc_format actual;
    if (o->accepted || !healthy(o) || lvnc_format_status(o, &actual) != 1 ||
        memcmp(format, &actual, sizeof(actual)) != 0)
        return fail(o, EPROTO);
    o->accepted = true;
    return 0;
}
int lvnc_arm_credit(struct lvnc_owner *o, uint64_t request, uint64_t generation) {
    int check = checked_owner(o);
    if (check < 0)
        return check;
    if (!healthy_format(o) || !request || request <= o->last_request || generation != 1 ||
        o->armed || o->full || o->staged || o->dequeued != o->queued || o->queue_errors)
        return fail(o, EPROTO);
    if (clock_gettime(CLOCK_MONOTONIC, &o->armed_at) < 0)
        return fail(o, errno);
    o->last_request = o->request = request;
    o->sent_offset = 0;
    o->baseline_dequeued = o->dequeued;
    o->baseline_queued = o->queued;
    o->baseline_copied = o->copied;
    o->armed = true;
    process(o);
    return o->error ? -o->error : 0;
}
int lvnc_read_chunk(struct lvnc_owner *o, uint64_t request, uint64_t generation,
                    uint32_t offset, void *destination, size_t capacity, uint32_t *count) {
    int check = checked_owner(o);
    if (check < 0 || !destination || !count)
        return check < 0 ? check : -EINVAL;
    *count = 0;
    if (!healthy_format(o) || !o->full || o->armed || request != o->request || generation != 1 ||
        offset != o->sent_offset || offset >= o->format.bytes || offset % LVNC_CHUNK_BYTES)
        return fail(o, EPROTO);
    uint32_t length = o->format.bytes - offset;
    if (length > LVNC_CHUNK_BYTES)
        length = LVNC_CHUNK_BYTES;
    if (capacity < length)
        return fail(o, EMSGSIZE);
    if (o->staged && o->staged_count != length)
        return fail(o, EPROTO);
    memcpy(destination, o->pixels + offset, length);
    o->staged = true;
    o->staged_count = length;
    *count = length;
    return 0;
}
int lvnc_commit_chunk(struct lvnc_owner *o, uint64_t request, uint64_t generation,
                      uint32_t offset, uint32_t count) {
    int check = checked_owner(o);
    if (check < 0)
        return check;
    if (!healthy_format(o) || !o->full || !o->staged || request != o->request || generation != 1 ||
        offset != o->sent_offset || count != o->staged_count || count == 0 ||
        count > o->format.bytes - o->sent_offset)
        return fail(o, EPROTO);
    o->sent_offset += count;
    o->staged = false;
    o->staged_count = 0;
    if (o->sent_offset == o->format.bytes) {
        o->full = false;
        o->request = 0;
    }
    return 0;
}
int lvnc_cancel_empty(struct lvnc_owner *o, uint64_t request, uint64_t generation,
                      struct lvnc_empty *receipt) {
    int check = checked_owner(o);
    if (check < 0 || !receipt)
        return check < 0 ? check : -EINVAL;
    memset(receipt, 0, sizeof(*receipt));
    if (!healthy_format(o) || !o->armed || o->full || o->staged ||
        !request || request != o->request || generation != 1 || o->sent_offset != 0 ||
        o->dequeued != o->baseline_dequeued || o->queued != o->baseline_queued ||
        o->copied != o->baseline_copied || o->dequeued != o->queued || o->queue_errors)
        return fail(o, EPROTO);
    struct timespec now;
    if (clock_gettime(CLOCK_MONOTONIC, &now) < 0)
        return fail(o, errno);
    int64_t seconds = (int64_t)now.tv_sec - (int64_t)o->armed_at.tv_sec;
    int64_t nanos = (int64_t)now.tv_nsec - (int64_t)o->armed_at.tv_nsec;
    /*100ms threshold, fixed origin; no huge multiply or peer clock accepted. */
    if (seconds < 0 || (seconds == 0 && nanos < 0))
        return fail(o, EIO);
    if (seconds == 0 && (uint64_t)nanos < LVNC_EMPTY_WINDOW_NS)
        return -EAGAIN;
    if (seconds == 1 && nanos < 0 && (uint64_t)(1000000000ll + nanos) < LVNC_EMPTY_WINDOW_NS)
        return -EAGAIN;
    o->armed = false;
    o->request = 0;
    *receipt = (struct lvnc_empty) { .request = request, .generation = generation,
        .dequeued = o->dequeued, .queued = o->queued };
    return 0;
}
int lvnc_stop(struct lvnc_owner *o, struct lvnc_status *s) {
    int check = checked_owner(o);
    if (check < 0 || !s)
        return check < 0 ? check : -EINVAL;
    if (!o->started || o->stopping || o->stopped)
        return -EINVAL;
    o->stopping = true;
    o->armed = false;
    if (o->stream_hook_added) { spa_hook_remove(&o->stream_hook); o->stream_hook_added = false; }
    if (o->stream) {
        if (pw_stream_disconnect(o->stream) < 0)
            fail(o, EIO);
        pw_stream_destroy(o->stream);
        o->stream = NULL;
    }
    if (o->entered) { pw_loop_leave(o->loop); o->entered = false; }
    if (o->dequeued != o->queued || o->queue_errors)
        fail(o, EIO);
    o->stopped = true;
    status_of(o, s);
    return o->error ? -o->error : 0;
}
void lvnc_disconnect(struct lvnc_owner *o) {
    if (!same_thread(o) || !o->core || o->stream || o->entered || !o->stopped)
        _exit(104);
    if (o->core_hook_added) { spa_hook_remove(&o->core_hook); o->core_hook_added = false; }
    struct pw_core *core = o->core;
    o->core = NULL;
    if (pw_core_disconnect(core) != 0)
        _exit(105);
}
void lvnc_destroy(struct lvnc_owner *o) {
    if (!o)
        return;
    if (!same_thread(o) || o->core || o->stream || o->entered)
        _exit(106);
    if (o->core_props)
        pw_properties_free(o->core_props);
    if (o->node_props)
        pw_properties_free(o->node_props);
    if (o->context)
        pw_context_destroy(o->context);
    if (o->loop)
        pw_loop_destroy(o->loop);
    free(o->pixels);
    free(o);
    pw_deinit();
}
