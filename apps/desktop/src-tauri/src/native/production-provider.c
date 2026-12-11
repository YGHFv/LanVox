/* Opt-in C8f diagnostic; new exact-SHA native qualification pending.
 * production_approved=false. Public PipeWire0.3.48 API, private synthetic server.
 * Original implementation informed by fixed0.3.48 video-src/public headers;
 * no copied cursor/rendering code or protocol implementation. See README.
 */
#define _GNU_SOURCE
#include "production-provider.h"
#include <pipewire/pipewire.h>
#include <pipewire/global.h>
#include <pipewire/impl-module.h>
#include <pipewire/loop.h>
#include <spa/param/video/format-utils.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <unistd.h>
#include <fcntl.h>
#include <errno.h>
#include <limits.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>
#include <stdio.h>
#include <string.h>
#include "production-node-identity.h"

#define WIDTH 256u
#define HEIGHT 128u
#define STRIDE (WIDTH * 4u)
#define FRAME_BYTES (STRIDE * HEIGHT)
#define MAX_OBJECTS 64u
#define MARKER_KEY "lanvox.fixture.marker"
#define SERVER_NAME "lanvox-p1-fixture"
#define RECORD_BYTES 64u
#define CONTROL_BUFFER_BYTES 4096u
#define KIND_SOURCE_READY 1u
#define KIND_LINK_ACTIVE 2u
#define KIND_STOPPED 3u
#define KIND_ERROR 4u
#define KIND_BIND_HELPER 16u
#define KIND_STOP 17u
#define KIND_TERMINAL_ARM 18u
#define KIND_TERMINAL_ACK 5u

enum object_kind { OBJECT_NONE, OBJECT_CLIENT, OBJECT_NODE, OBJECT_PORT };
struct registry_object {
    struct lanvox_production_provider *owner;
    enum object_kind kind;
    uint32_t id;
    struct pw_proxy *proxy;
    struct spa_hook listener;
    struct pw_properties *properties;
    bool info_seen;
    enum pw_direction direction;
};
struct lanvox_production_provider {
    struct pw_loop *loop;
    struct pw_context *context;
    struct pw_core *core;
    struct pw_registry *registry;
    struct pw_stream *source;
    struct pw_link *link;
    struct spa_source *timer;
    struct spa_hook core_listener, registry_listener, source_listener;
    struct spa_hook link_listener, link_proxy_listener;
    bool core_hook, registry_hook, source_hook, link_hook, link_proxy_hook;
    bool entered, teardown, stopping, stopped, bind_seen, format_ok;
    bool source_ready_sent, link_active_seen, link_active_sent, error_sent;
    int error;
    int control_fd;
    uint64_t operation, epoch;
    uint64_t capture_operation, capture_epoch;
    uint32_t mode; /*1 static,2 BGRx,3 RGBx*/
    bool terminal_armed;
    char marker[33];
    uint32_t helper_pid, connector_pid;
    uint32_t source_node, source_port, input_client, input_node, input_port;
    uint32_t link_global;
    uint64_t dequeued, queued, queue_errors, filled;
    int sync_seq;
    bool sync_done;
    struct registry_object objects[MAX_OBJECTS];
};

static void fail_at(struct lanvox_production_provider *s, int error, unsigned line)
{
    if (!s->error && !s->teardown) {
        int saved_errno = errno;
        s->error = error > 0 ? error : EIO;
        /* Fixed local diagnostics only, never provider text or pixel bytes. */
        (void)fprintf(stderr, "lanvox-source-error line=%u errno=%d\n", line, s->error);
        errno = saved_errno;
    }
}
#define fail(server, error) fail_at((server), (error), (unsigned)__LINE__)
static const char *property(struct registry_object *o, const char *key)
{
    return o->properties ? pw_properties_get(o->properties, key) : NULL;
}
static bool matches_number(struct registry_object *o, const char *key, uint32_t expected)
{
    uint32_t actual;
    return parse_u32(property(o, key), &actual) && actual == expected;
}
static void put32(unsigned char *p, uint32_t value)
{
    for (unsigned i = 0; i != 4; ++i)
        p[i] = (unsigned char)(value >> (24u - 8u * i));
}
static void put64(unsigned char *p, uint64_t value)
{
    for (unsigned i = 0; i != 8; ++i)
        p[i] = (unsigned char)(value >> (56u - 8u * i));
}
static uint32_t get32(const unsigned char *p)
{
    return (uint32_t)p[0] << 24 | (uint32_t)p[1] << 16 | (uint32_t)p[2] << 8 | p[3];
}
static void make_record(struct lanvox_production_provider *s, unsigned char *record, unsigned kind)
{
    memset(record, 0, RECORD_BYTES);
    memcpy(record, "LVFS", 4);
    record[5] = 1;
    record[7] = (unsigned char)kind;
    put64(record + 8, s->operation);
    put64(record + 16, s->epoch);
}
static int send_record(struct lanvox_production_provider *s, const unsigned char *record)
{
    ssize_t count = send(s->control_fd, record, RECORD_BYTES, MSG_DONTWAIT | MSG_NOSIGNAL);
    if (count < 0)
        return -errno;
    return count == RECORD_BYTES ? 0 : -EIO;
}
/* Drain every delivered SCM_RIGHTS before ANY header/length/truncation decision.
 * Kernel closes undisclosed truncated rights; disclosed rights are ours here.
 * Unknown ancillary is rejected too. No caller supplied numeric fd is closed. */
static int receive_command(struct lanvox_production_provider *s)
{
    unsigned char bytes[RECORD_BYTES];
    union { struct cmsghdr align; unsigned char bytes[CONTROL_BUFFER_BYTES]; } ancillary;
    struct iovec iov = { .iov_base = bytes, .iov_len = sizeof(bytes) };
    struct msghdr msg = { .msg_iov = &iov, .msg_iovlen = 1,
        .msg_control = ancillary.bytes, .msg_controllen = sizeof(ancillary.bytes) };
    ssize_t count = recvmsg(s->control_fd, &msg, MSG_DONTWAIT | MSG_CMSG_CLOEXEC);
    if (count < 0)
        return errno == EAGAIN || errno == EWOULDBLOCK ? 0 : -errno;
    bool found_ancillary = false;
    for (struct cmsghdr *c = CMSG_FIRSTHDR(&msg); c; c = CMSG_NXTHDR(&msg, c)) {
        found_ancillary = true;
        if (c->cmsg_level == SOL_SOCKET && c->cmsg_type == SCM_RIGHTS &&
            c->cmsg_len >= CMSG_LEN(0)) {
            size_t length = c->cmsg_len - CMSG_LEN(0);
            for (size_t offset = 0; offset + sizeof(int) <= length; offset += sizeof(int)) {
                int fd;
                memcpy(&fd, (const unsigned char *)CMSG_DATA(c) + offset, sizeof(fd));
                (void)close(fd);
            }
        }
    }
    if (found_ancillary || (msg.msg_flags & (MSG_TRUNC | MSG_CTRUNC)) || count != RECORD_BYTES)
        return -EPROTO;
    unsigned char expected[RECORD_BYTES];
    unsigned kind = bytes[7];
    make_record(s, expected, kind);
    /* Header incl version/kind high byte + reserved bytes24..31 is exact. */
    if (memcmp(bytes, expected, 32) != 0)
        return -EPROTO;
    if (kind == KIND_BIND_HELPER) {
        if (!s->source_ready_sent || s->bind_seen || s->stopping)
            return -EPROTO;
        uint32_t helper = get32(bytes + 32), connector = get32(bytes + 36);
        if (!helper || !connector || helper > INT_MAX || connector > INT_MAX ||
            memcmp(bytes + 56, expected + 56, RECORD_BYTES - 56) != 0)
            return -EPROTO;
        s->capture_operation = 0; s->capture_epoch = 0;
        for (unsigned i = 0; i != 8; ++i) {
            s->capture_operation = (s->capture_operation << 8) | bytes[40 + i];
            s->capture_epoch = (s->capture_epoch << 8) | bytes[48 + i];
        }
        if (!s->capture_operation || !s->capture_epoch) return -EPROTO;
        s->helper_pid = helper;
        s->connector_pid = connector;
        s->bind_seen = true;
    } else if (kind == KIND_TERMINAL_ARM) {
        if (!s->link_active_sent || s->terminal_armed || s->stopping ||
            memcmp(bytes + 32, expected + 32, RECORD_BYTES - 32) != 0) return -EPROTO;
        s->terminal_armed = true;
        if (pw_loop_update_timer(s->loop, s->timer, NULL, NULL, false) < 0) return -EIO;
        unsigned char ack[RECORD_BYTES];
        make_record(s, ack, KIND_TERMINAL_ACK);
        return send_record(s, ack) < 0 ? -EIO : 1;
    } else if (kind == KIND_STOP) {
        if (s->stopping || memcmp(bytes + 32, expected + 32, RECORD_BYTES - 32) != 0)
            return -EPROTO;
        s->stopping = true;
    } else {
        return -EPROTO;
    }
    return 1;
}
static bool bounded_properties(const struct spa_dict *properties)
{
    if (!properties || properties->n_items > 64u)
        return false;
    size_t total = 0;
    for (uint32_t i = 0; i < properties->n_items; ++i) {
        const char *key = properties->items[i].key;
        const char *value = properties->items[i].value;
        size_t k = key ? strnlen(key, 129) : 0;
        size_t v = value ? strnlen(value, 513) : 0;
        if (!key || !k || k > 128 || v > 512)
            return false;
        total += k + v + 2;
        if (total > 8192) return false;
    }
    return true;
}
static void update_properties(struct registry_object *o, const struct spa_dict *properties)
{
    if (!properties)
        return;
    if (!bounded_properties(properties)) { fail(o->owner, EOVERFLOW); return; }
    if (!o->properties) {
        o->properties = pw_properties_new_dict(properties);
        if (!o->properties)
            fail(o->owner, ENOMEM);
    } else if (pw_properties_update(o->properties, properties) < 0) {
        fail(o->owner, ENOMEM);
    }
    if (o->properties && !bounded_properties(&o->properties->dict))
        fail(o->owner, EOVERFLOW);
}
static void client_info(void *data, const struct pw_client_info *info)
{
    struct registry_object *o = data;
    update_properties(o, info->props);
    o->info_seen = true;
}
static void node_info(void *data, const struct pw_node_info *info)
{
    struct registry_object *o = data;
    update_properties(o, info->props);
    o->info_seen = true;
    if (info->state == PW_NODE_STATE_ERROR)
        fail(o->owner, EIO);
}
static void port_info(void *data, const struct pw_port_info *info)
{
    struct registry_object *o = data;
    update_properties(o, info->props);
    o->direction = info->direction;
    o->info_seen = true;
}
static const struct pw_client_events client_events = {
    PW_VERSION_CLIENT_EVENTS, .info = client_info,
};
static const struct pw_node_events node_events = {
    PW_VERSION_NODE_EVENTS, .info = node_info,
};
static const struct pw_port_events port_events = {
    PW_VERSION_PORT_EVENTS, .info = port_info,
};
static void registry_global(void *data, uint32_t id, uint32_t permissions,
                            const char *type, uint32_t version, const struct spa_dict *props)
{
    struct lanvox_production_provider *s = data;
    (void)permissions;
    if (s->teardown || s->error)
        return;
    enum object_kind kind;
    uint32_t supported;
    const void *events;
    if (strcmp(type, PW_TYPE_INTERFACE_Client) == 0) {
        kind = OBJECT_CLIENT; supported = PW_VERSION_CLIENT; events = &client_events;
    } else if (strcmp(type, PW_TYPE_INTERFACE_Node) == 0) {
        kind = OBJECT_NODE; supported = PW_VERSION_NODE; events = &node_events;
    } else if (strcmp(type, PW_TYPE_INTERFACE_Port) == 0) {
        kind = OBJECT_PORT; supported = PW_VERSION_PORT; events = &port_events;
    } else {
        return;
    }
    struct registry_object *o = NULL;
    for (unsigned i = 0; i < MAX_OBJECTS; ++i) {
        if (s->objects[i].kind != OBJECT_NONE && s->objects[i].id == id) {
            fail(s, EEXIST); return;
        }
        if (!o && s->objects[i].kind == OBJECT_NONE)
            o = &s->objects[i];
    }
    if (!o) { fail(s, ENOSPC); return; }
    o->owner = s; o->kind = kind; o->id = id;
    update_properties(o, props);
    o->proxy = pw_registry_bind(s->registry, id, type, version < supported ? version : supported, 0);
    if (!o->proxy) { fail(s, errno); return; }
    pw_proxy_add_object_listener(o->proxy, &o->listener, events, o);
}
static void clear_object(struct registry_object *o)
{
    if (o->proxy) {
        spa_hook_remove(&o->listener);
        pw_proxy_destroy(o->proxy);
    }
    if (o->properties)
        pw_properties_free(o->properties);
    memset(o, 0, sizeof(*o));
}
static void registry_remove(void *data, uint32_t id)
{
    struct lanvox_production_provider *s = data;
    if (!s->teardown && !s->stopping &&
        (id == s->source_node || id == s->source_port || (!s->terminal_armed &&
         (id == s->input_client || id == s->input_node || id == s->input_port))))
        fail(s, ENOENT);
    for (unsigned i = 0; i < MAX_OBJECTS; ++i)
        if (s->objects[i].kind != OBJECT_NONE && s->objects[i].id == id)
            clear_object(&s->objects[i]);
}
static const struct pw_registry_events registry_events = {
    PW_VERSION_REGISTRY_EVENTS, .global = registry_global, .global_remove = registry_remove,
};
static void core_done(void *data, uint32_t id, int seq)
{
    struct lanvox_production_provider *s = data;
    if (id == PW_ID_CORE && seq == s->sync_seq)
        s->sync_done = true;
}
static void core_error(void *data, uint32_t id, int seq, int res, const char *message)
{
    (void)id; (void)seq; (void)message;
    fail(data, res < 0 && res != INT_MIN ? -res : EIO);
}
static const struct pw_core_events core_events = {
    PW_VERSION_CORE_EVENTS, .done = core_done, .error = core_error,
};
static void timeout(void *data, uint64_t expirations)
{
    struct lanvox_production_provider *s = data;
    (void)expirations;
    if (!s->error && !s->stopping && !s->teardown &&
        pw_stream_trigger_process(s->source) < 0)
        fail(s, EIO);
}
static void source_state(void *data, enum pw_stream_state old, enum pw_stream_state state,
                         const char *error)
{
    struct lanvox_production_provider *s = data;
    (void)old; (void)error;
    if (s->teardown)
        return;
    struct timespec first = { .tv_sec = 0, .tv_nsec = 1 };
    struct timespec interval = { .tv_sec = 0, .tv_nsec = 33333333 };
    bool run = state == PW_STREAM_STATE_STREAMING && s->mode != 1 && !s->terminal_armed && !s->stopping && !s->error;
    if (pw_loop_update_timer(s->loop, s->timer,
                            run ? &first : NULL, run ? &interval : NULL, false) < 0)
        fail(s, EIO);
    if (!s->terminal_armed && (state == PW_STREAM_STATE_ERROR ||
        (state == PW_STREAM_STATE_UNCONNECTED && !s->stopping)))
        fail(s, EIO);
}
static void source_format(void *data, uint32_t id, const struct spa_pod *param)
{
    struct lanvox_production_provider *s = data;
    if (s->teardown || id != SPA_PARAM_Format)
        return;
    bool had_format = s->format_ok;
    s->format_ok = false;
    if (!param) {
        /* Initial unset format is pending, loss of an accepted format is terminal. */
        if (had_format && !s->stopping && !s->terminal_armed) fail(s, EPROTO);
        return;
    }
    struct spa_video_info_raw info = { 0 };
    uint32_t media, subtype;
    if (spa_format_parse(param, &media, &subtype) < 0 ||
        media != SPA_MEDIA_TYPE_video || subtype != SPA_MEDIA_SUBTYPE_raw ||
        spa_format_video_raw_parse(param, &info) < 0 ||
        info.format != (s->mode == 3 ? SPA_VIDEO_FORMAT_RGBx : SPA_VIDEO_FORMAT_BGRx) || info.size.width != WIDTH ||
        info.size.height != HEIGHT || info.framerate.num != 30 || info.framerate.denom != 1 ||
        info.interlace_mode != SPA_VIDEO_INTERLACE_MODE_PROGRESSIVE || info.views > 1 ||
        info.multiview_mode != 0 || info.multiview_flags != 0 ||
        spa_pod_find_prop(param, NULL, SPA_FORMAT_VIDEO_modifier) != NULL) {
        fail(s, ENOTSUP); return;
    }
    unsigned char storage[512];
    struct spa_pod_builder b = SPA_POD_BUILDER_INIT(storage, sizeof(storage));
    const struct spa_pod *params[1];
    params[0] = spa_pod_builder_add_object(&b, SPA_TYPE_OBJECT_ParamBuffers, SPA_PARAM_Buffers,
        SPA_PARAM_BUFFERS_buffers, SPA_POD_CHOICE_RANGE_Int(4, 2, 4),
        SPA_PARAM_BUFFERS_blocks, SPA_POD_Int(1),
        SPA_PARAM_BUFFERS_size, SPA_POD_Int(FRAME_BYTES),
        SPA_PARAM_BUFFERS_stride, SPA_POD_Int(STRIDE),
        SPA_PARAM_BUFFERS_dataType, SPA_POD_CHOICE_FLAGS_Int(1u << SPA_DATA_MemFd));
    if (!params[0] || pw_stream_update_params(s->source, params, 1) < 0) {
        fail(s, EIO); return;
    }
    s->format_ok = true;
}
/* Pattern n starts1: B=(x+n)%256,G=(y^n)%256,R=(x+y+3*n)%256,x=255.
 * Every row/all3072bytes written; no uninitialized padding or host endian casts.
 * Exactly one queue attempt for each successful dequeue, including rejection. */
static void source_process(void *data)
{
    struct lanvox_production_provider *s = data;
    if (s->mode == 1 || s->terminal_armed) return;
    struct pw_buffer *b = pw_stream_dequeue_buffer(s->source);
    if (!b)
        return;
    ++s->dequeued;
    bool valid = s->format_ok && !s->error && !s->stopping && !s->teardown;
    struct spa_buffer *buffer = b->buffer;
    struct spa_data *d = NULL;
    if (!buffer || buffer->n_datas != 1 || !buffer->datas)
        valid = false;
    else
        d = &buffer->datas[0];
    /* The local buffer may expose mapped shared memory as MemPtr. Both
     * representations still require the original writable bounded plane. */
    if (valid && (!d->data || !d->chunk ||
                  (d->type != SPA_DATA_MemFd && d->type != SPA_DATA_MemPtr) ||
                  !(d->flags & SPA_DATA_FLAG_WRITABLE) ||
                  (d->flags & ~(SPA_DATA_FLAG_READABLE | SPA_DATA_FLAG_WRITABLE)) ||
                  d->maxsize < FRAME_BYTES || d->maxsize > FRAME_BYTES * 4u ||
                  s->filled == UINT32_MAX))
        valid = false;
    if (valid) {
        unsigned char *pixels = d->data;
        uint32_t n = (uint32_t)s->filled + 1u;
        for (uint32_t y = 0; y < HEIGHT; ++y)
            for (uint32_t x = 0; x < WIDTH; ++x) {
                size_t offset = y * STRIDE + x * 4u;
                unsigned char blue = (unsigned char)(x + n);
                unsigned char red = (unsigned char)(x + y + 3u * n);
                pixels[offset] = s->mode == 3 ? red : blue;
                pixels[offset + 1] = (unsigned char)(y ^ n);
                pixels[offset + 2] = s->mode == 3 ? blue : red;
                pixels[offset + 3] = (unsigned char)(x ^ y ^ n);
            }
        d->chunk->offset = 0;
        d->chunk->size = FRAME_BYTES;
        d->chunk->stride = STRIDE;
        d->chunk->flags = 0;
        ++s->filled;
    } else {
        if (!s->error && !s->stopping && !s->teardown) {
            int saved_errno = errno;
            (void)fprintf(stderr, "lanvox-source-buffer-reject format=%u error=%d stopping=%u teardown=%u "
                "buffer=%u datas=%u array=%u data=%u mapped=%u chunk=%u type=%u flags=%u maxsize=%u filled=%llu\n",
                (unsigned)s->format_ok, s->error, (unsigned)s->stopping, (unsigned)s->teardown,
                (unsigned)(buffer != NULL), buffer ? (unsigned)buffer->n_datas : 0u,
                (unsigned)(buffer && buffer->datas), (unsigned)(d != NULL),
                (unsigned)(d && d->data), (unsigned)(d && d->chunk),
                d ? (unsigned)d->type : 0u, d ? (unsigned)d->flags : 0u,
                d ? (unsigned)d->maxsize : 0u, (unsigned long long)s->filled);
            errno = saved_errno;
        }
        if (d && d->chunk) { d->chunk->size = 0; d->chunk->flags = SPA_CHUNK_FLAG_CORRUPTED; }
        if (!s->stopping && !s->teardown) fail(s, EPROTO);
    }
    int result = pw_stream_queue_buffer(s->source, b);
    if (result < 0) { ++s->queue_errors; fail(s, EIO); }
    else ++s->queued;
}
static const struct pw_stream_events source_events = {
    PW_VERSION_STREAM_EVENTS, .state_changed = source_state,
    .param_changed = source_format, .process = source_process,
};
static void link_info(void *data, const struct pw_link_info *info)
{
    struct lanvox_production_provider *s = data;
    if (s->teardown || s->stopping || s->terminal_armed)
        return;
    if (info->output_node_id != s->source_node || info->output_port_id != s->source_port ||
        info->input_node_id != s->input_node || info->input_port_id != s->input_port) {
        fail(s, EPROTO); return;
    }
    if (info->state == PW_LINK_STATE_ERROR || info->state == PW_LINK_STATE_UNLINKED)
        fail(s, EIO);
    if (info->state == PW_LINK_STATE_ACTIVE) {
        s->link_global = info->id;
        s->link_active_seen = true;
    }
}
static void link_removed(void *data)
{
    struct lanvox_production_provider *s = data;
    if (!s->stopping && !s->teardown && !s->terminal_armed) fail(s, ENOENT);
}
static const struct pw_link_events link_events = {
    PW_VERSION_LINK_EVENTS, .info = link_info,
};
static void link_proxy_error(void *data, int seq, int res, const char *message)
{
    struct lanvox_production_provider *s = data;
    if (!s->terminal_armed) core_error(data, 0, seq, res, message);
}
static const struct pw_proxy_events link_proxy_events = {
    PW_VERSION_PROXY_EVENTS, .removed = link_removed, .error = link_proxy_error,
};

static struct registry_object *object_by_id(struct lanvox_production_provider *s, uint32_t id,
                                            enum object_kind kind)
{
    for (unsigned i = 0; i < MAX_OBJECTS; ++i)
        if (s->objects[i].kind == kind && s->objects[i].id == id && s->objects[i].info_seen)
            return &s->objects[i];
    return NULL;
}
static bool operation_matches(struct lanvox_production_provider *s, struct registry_object *o)
{
    char decimal[21];
    (void)snprintf(decimal, sizeof(decimal), "%llu", (unsigned long long)s->operation);
    return equal(property(o, "lanvox.qualification.operation"), decimal);
}
static void resolve_source(struct lanvox_production_provider *s)
{
    uint32_t node = pw_stream_get_node_id(s->source);
    if (node == PW_ID_ANY)
        return;
    struct registry_object *source = object_by_id(s, node, OBJECT_NODE);
    if (!source)
        return;
    if (!equal(property(source, PW_KEY_NODE_NAME), "lanvox-p1-output") ||
        !equal(property(source, MARKER_KEY), s->marker) || !operation_matches(s, source)) {
        fail(s, EPROTO); return;
    }
    if (s->source_node != PW_ID_ANY && s->source_node != node) {
        fail(s, EPROTO); return;
    }
    s->source_node = node;
    uint32_t port = PW_ID_ANY;
    for (unsigned i = 0; i < MAX_OBJECTS; ++i) {
        struct registry_object *o = &s->objects[i];
        if (o->kind != OBJECT_PORT || !o->info_seen ||
            !matches_number(o, PW_KEY_NODE_ID, node))
            continue;
        if (o->direction != PW_DIRECTION_OUTPUT || port != PW_ID_ANY) {
            fail(s, EPROTO); return;
        }
        port = o->id;
    }
    if (port != PW_ID_ANY)
        s->source_port = port;
}
/* Called OUTSIDE protocol callbacks after each loop iteration. Keep client,
 * node and port proxy observations live; don't assume registry ordering. */
static void resolve_input(struct lanvox_production_provider *s)
{
    if (!s->bind_seen || s->terminal_armed || s->stopping || s->error)
        return;
    uint32_t client = PW_ID_ANY, node = PW_ID_ANY, port = PW_ID_ANY;
    for (unsigned i = 0; i < MAX_OBJECTS; ++i) {
        struct registry_object *o = &s->objects[i];
        if (o->kind != OBJECT_CLIENT || !o->info_seen ||
            !matches_number(o, PW_KEY_SEC_PID, s->connector_pid) ||
            !matches_number(o, PW_KEY_APP_PROCESS_ID, s->helper_pid)) continue;
        /* The immutable server-side peercred belongs to original CONNECTOR.
         * app PID is only a helper self-report, correlated with actual Owner's
         * announcement over the private inherited channel. Neither authorizes
         * kill/wait; this module never uses a PID in process syscalls. */
        if (!matches_number(o, PW_KEY_SEC_PID, s->connector_pid) ||
            !matches_number(o, PW_KEY_SEC_UID, (uint32_t)getuid()) ||
            !matches_number(o, PW_KEY_APP_PROCESS_ID, s->helper_pid) ||
            client != PW_ID_ANY) {
            fail(s, EPROTO); return;
        }
        client = o->id;
    }
    if (client == PW_ID_ANY)
        return;
    for (unsigned i = 0; i < MAX_OBJECTS; ++i) {
        struct registry_object *o = &s->objects[i];
        if (o->kind != OBJECT_NODE || !o->info_seen ||
            !matches_number(o, PW_KEY_CLIENT_ID, client))
            continue;
        char operation[21], epoch[21], target[11];
        (void)snprintf(operation, sizeof(operation), "%llu", (unsigned long long)s->capture_operation);
        (void)snprintf(epoch, sizeof(epoch), "%llu", (unsigned long long)s->capture_epoch);
        (void)snprintf(target, sizeof(target), "%u", s->source_node);
        const struct lanvox_node_identity_input input = {
            property(o, PW_KEY_NODE_NAME), property(o, "lanvox.capture.operation"),
            property(o, "lanvox.capture.epoch"), property(o, PW_KEY_NODE_TARGET),
            property(o, PW_KEY_APP_PROCESS_ID)
        };
        const struct lanvox_node_identity_expected expected = {
            operation, epoch, target, s->helper_pid
        };
        const struct lanvox_node_identity_result identity =
            lanvox_node_identity_check(input, expected, node != PW_ID_ANY);
        if (identity.mismatch_mask != 0u) {
            int saved_errno = errno;
            if (!s->error && !s->teardown)
                (void)fprintf(stderr, "lanvox-source-input-identity mismatch_mask=%u missing_mask=%u invalid_pid=%u\n",
                    (unsigned)identity.mismatch_mask, (unsigned)identity.missing_mask,
                    identity.invalid_pid ? 1u : 0u);
            errno = saved_errno;
            fail(s, EPROTO); return;
        }
        node = o->id;
    }
    if (node == PW_ID_ANY)
        return;
    for (unsigned i = 0; i < MAX_OBJECTS; ++i) {
        struct registry_object *o = &s->objects[i];
        if (o->kind != OBJECT_PORT || !o->info_seen ||
            !matches_number(o, PW_KEY_NODE_ID, node))
            continue;
        if (o->direction != PW_DIRECTION_INPUT || port != PW_ID_ANY) {
            fail(s, EPROTO); return;
        }
        port = o->id;
    }
    if (s->input_client != PW_ID_ANY &&
        (s->input_client != client || s->input_node != node || s->input_port != port)) {
        fail(s, EPROTO); return;
    }
    if (port == PW_ID_ANY)
        return;
    s->input_client = client; s->input_node = node; s->input_port = port;
    if (s->link || s->source_port == PW_ID_ANY)
        return;
    char output_node[11], output_port[11], input_node[11], input_port[11];
    (void)snprintf(output_node, sizeof(output_node), "%u", s->source_node);
    (void)snprintf(output_port, sizeof(output_port), "%u", s->source_port);
    (void)snprintf(input_node, sizeof(input_node), "%u", s->input_node);
    (void)snprintf(input_port, sizeof(input_port), "%u", s->input_port);
    struct pw_properties *properties = pw_properties_new(
        PW_KEY_LINK_OUTPUT_NODE, output_node, PW_KEY_LINK_OUTPUT_PORT, output_port,
        PW_KEY_LINK_INPUT_NODE, input_node, PW_KEY_LINK_INPUT_PORT, input_port,
        PW_KEY_OBJECT_LINGER, "false", NULL);
    if (!properties) { fail(s, ENOMEM); return; }
    s->link = pw_core_create_object(s->core, "link-factory", PW_TYPE_INTERFACE_Link,
                                    PW_VERSION_LINK, &properties->dict, 0);
    pw_properties_free(properties);
    if (!s->link) { fail(s, errno); return; }
    if (pw_link_add_listener(s->link, &s->link_listener, &link_events, s) < 0) {
        fail(s, EIO); return;
    }
    s->link_hook = true;
    pw_proxy_add_listener((struct pw_proxy *)s->link, &s->link_proxy_listener,
                           &link_proxy_events, s);
    s->link_proxy_hook = true;
}
struct module_set { unsigned seen; };
static int inspect_module(void *data, struct pw_global *global)
{
    static const char *const names[] = {
        "libpipewire-module-protocol-native", "libpipewire-module-client-node",
        "libpipewire-module-link-factory", "libpipewire-module-access",
    };
    struct module_set *set = data;
    if (!pw_global_is_type(global, PW_TYPE_INTERFACE_Module))
        return 0;
    struct pw_impl_module *module = pw_global_get_object(global);
    const struct pw_module_info *info = pw_impl_module_get_info(module);
    for (unsigned i = 0; info && info->name && i < 4; ++i)
        if (strcmp(info->name, names[i]) == 0) {
            unsigned bit = 1u << i;
            if (set->seen & bit) return -EEXIST;
            set->seen |= bit;
            return 0;
        }
    return -EPROTO;
}
static int validate_control(int fd)
{
    int value;
    socklen_t length = sizeof(value);
    if (fd < 3 || getsockopt(fd, SOL_SOCKET, SO_TYPE, &value, &length) < 0 ||
        length != sizeof(value) || value != SOCK_SEQPACKET)
        return -EINVAL;
    length = sizeof(value);
    if (getsockopt(fd, SOL_SOCKET, SO_DOMAIN, &value, &length) < 0 ||
        length != sizeof(value) || value != AF_UNIX)
        return -EINVAL;
    length = sizeof(value);
    if (getsockopt(fd, SOL_SOCKET, SO_PASSCRED, &value, &length) < 0 ||
        length != sizeof(value) || value)
        return -EINVAL;
    struct sockaddr_storage peer;
    length = sizeof(peer);
    if (getpeername(fd, (struct sockaddr *)&peer, &length) < 0 || peer.ss_family != AF_UNIX)
        return -EINVAL;
    int status = fcntl(fd, F_GETFL), flags = fcntl(fd, F_GETFD);
    if (status < 0 || flags < 0 || !(status & O_NONBLOCK) || !(flags & FD_CLOEXEC))
        return -EINVAL;
    return 0;
}
static bool checked_paths(const struct lanvox_production_provider_options *o)
{
    struct stat runtime, config;
    if (!o->runtime_dir || o->runtime_dir[0] != '/' ||
        !o->config_file || o->config_file[0] != '/' ||
        !equal(getenv("PIPEWIRE_CONFIG_NAME"), o->config_file) ||
        !equal(getenv("PIPEWIRE_RUNTIME_DIR"), o->runtime_dir) ||
        !equal(getenv("XDG_RUNTIME_DIR"), o->runtime_dir) ||
        lstat(o->runtime_dir, &runtime) < 0 || !S_ISDIR(runtime.st_mode) ||
        runtime.st_uid != getuid() || (runtime.st_mode & 0777) != 0700 ||
        lstat(o->config_file, &config) < 0 || !S_ISREG(config.st_mode) ||
        config.st_uid != getuid() || (config.st_mode & 0022) != 0)
        return false;
    /* Parent/launcher MUST separately pin all ancestors, expected config bytes,
     * exclusive owned output, exec/maps identity. lstat is not race-proof path
     * authorization and does not exclude ancestor symlinks; no such claim. */
    return true;
}
struct lanvox_production_provider *lanvox_production_provider_create(
    const struct lanvox_production_provider_options *o)
{
    if (!o || !o->operation || !o->epoch || o->mode < 1 || o->mode > 3 || !o->marker || strlen(o->marker) != 32 ||
        !checked_paths(o) || validate_control(o->control_fd) < 0) {
        errno = EINVAL; return NULL;
    }
    for (unsigned i = 0; i < 32; ++i)
        if (!((o->marker[i] >= '0' && o->marker[i] <= '9') ||
              (o->marker[i] >= 'a' && o->marker[i] <= 'f'))) {
            errno = EINVAL; return NULL;
        }
    struct lanvox_production_provider *s = calloc(1, sizeof(*s));
    if (!s) return NULL;
    s->control_fd = -1;
    s->operation = o->operation; s->epoch = o->epoch; s->mode = o->mode;
    memcpy(s->marker, o->marker, 33);
    s->source_node = s->source_port = s->input_client = s->input_node = s->input_port = PW_ID_ANY;
    s->link_global = PW_ID_ANY;
    s->loop = pw_loop_new(NULL);
    if (!s->loop) goto failed;
    s->context = pw_context_new(s->loop, NULL, 0);
    if (!s->context) goto failed;
    const struct pw_properties *props = pw_context_get_properties(s->context);
    struct module_set modules = { 0 };
    if (!equal(pw_properties_get(props, "lanvox.qualification"), "p1-private-source-v1") ||
        !equal(pw_properties_get(props, PW_KEY_CORE_DAEMON), "true") ||
        !equal(pw_properties_get(props, PW_KEY_CORE_NAME), SERVER_NAME) ||
        !equal(pw_properties_get(props, "support.dbus"), "false") ||
        pw_context_for_each_global(s->context, inspect_module, &modules) < 0 || modules.seen != 15u) {
        errno = EPROTO; goto failed;
    }
    s->core = pw_context_connect_self(s->context, NULL, 0);
    if (!s->core) goto failed;
    if (pw_core_add_listener(s->core, &s->core_listener, &core_events, s) < 0)
        goto failed;
    s->core_hook = true;
    s->registry = pw_core_get_registry(s->core, PW_VERSION_REGISTRY, 0);
    if (!s->registry) goto failed;
    if (pw_registry_add_listener(s->registry, &s->registry_listener, &registry_events, s) < 0)
        goto failed;
    s->registry_hook = true;
    s->timer = pw_loop_add_timer(s->loop, timeout, s);
    if (!s->timer) goto failed;
    char operation[21];
    (void)snprintf(operation, sizeof(operation), "%llu", (unsigned long long)s->operation);
    struct pw_properties *source_properties = pw_properties_new(
        PW_KEY_NODE_NAME, "lanvox-p1-output", PW_KEY_MEDIA_CLASS, "Video/Source",
        MARKER_KEY, s->marker, "lanvox.qualification.operation", operation, NULL);
    if (!source_properties) goto failed;
    s->source = pw_stream_new(s->core, "lanvox-p1-output", source_properties);
    if (!s->source) goto failed;
    pw_stream_add_listener(s->source, &s->source_listener, &source_events, s);
    s->source_hook = true;
    unsigned char storage[512];
    struct spa_pod_builder builder = SPA_POD_BUILDER_INIT(storage, sizeof(storage));
    const struct spa_pod *params[1];
    params[0] = spa_pod_builder_add_object(&builder, SPA_TYPE_OBJECT_Format, SPA_PARAM_EnumFormat,
        SPA_FORMAT_mediaType, SPA_POD_Id(SPA_MEDIA_TYPE_video),
        SPA_FORMAT_mediaSubtype, SPA_POD_Id(SPA_MEDIA_SUBTYPE_raw),
        SPA_FORMAT_VIDEO_format, SPA_POD_Id(s->mode == 3 ? SPA_VIDEO_FORMAT_RGBx : SPA_VIDEO_FORMAT_BGRx),
        SPA_FORMAT_VIDEO_size, SPA_POD_Rectangle(&SPA_RECTANGLE(WIDTH, HEIGHT)),
        SPA_FORMAT_VIDEO_framerate, SPA_POD_Fraction(&SPA_FRACTION(30, 1)),
        SPA_FORMAT_VIDEO_interlaceMode, SPA_POD_Id(SPA_VIDEO_INTERLACE_MODE_PROGRESSIVE));
    if (!params[0] || pw_stream_connect(s->source, PW_DIRECTION_OUTPUT, PW_ID_ANY,
        PW_STREAM_FLAG_DRIVER | PW_STREAM_FLAG_MAP_BUFFERS, params, 1) < 0)
        goto failed;
    s->sync_seq = pw_core_sync(s->core, PW_ID_CORE, 0);
    if (s->sync_seq < 0) goto failed;
    pw_loop_enter(s->loop);
    s->entered = true;
    s->control_fd = o->control_fd; /* ownership moves only after all setup succeeds */
    return s;
failed: {
    int saved = errno ? errno : EIO;
    lanvox_production_provider_destroy(s);
    errno = saved;
    return NULL;
}}
static void destroy_link(struct lanvox_production_provider *s)
{
    if (!s->link) return;
    if (s->link_hook) spa_hook_remove(&s->link_listener);
    if (s->link_proxy_hook) spa_hook_remove(&s->link_proxy_listener);
    pw_proxy_destroy((struct pw_proxy *)s->link);
    s->link = NULL; s->link_hook = false; s->link_proxy_hook = false;
}
static void report_error(struct lanvox_production_provider *s)
{
    if (!s->error_sent && s->control_fd >= 0) {
        unsigned char record[RECORD_BYTES];
        make_record(s, record, KIND_ERROR);
        put32(record + 32, (uint32_t)s->error);
        (void)send_record(s, record); /* best-effort error only, never retry */
        s->error_sent = true;
    }
}
int lanvox_production_provider_step(struct lanvox_production_provider *s)
{
    if (!s) return -EINVAL;
    if (s->stopped) return 1;
    if (!s->error) {
        int received = receive_command(s); /* at most ONE bounded record per step */
        if (received < 0) fail(s, -received);
    }
    if (!s->error && !s->stopping && pw_loop_iterate(s->loop, 0) < 0)
        fail(s, EIO);
    if (!s->error && !s->stopping) {
        resolve_source(s);
        if (!s->error && !s->source_ready_sent && s->sync_done &&
            s->source_node != PW_ID_ANY && s->source_port != PW_ID_ANY) {
            unsigned char record[RECORD_BYTES];
            make_record(s, record, KIND_SOURCE_READY);
            put32(record + 32, s->source_node); put32(record + 36, s->source_port);
            int result = send_record(s, record);
            if (result < 0) fail(s, -result);
            else s->source_ready_sent = true;
        }
        resolve_input(s);
        if (!s->error && s->link_active_seen && !s->link_active_sent) {
            unsigned char record[RECORD_BYTES];
            make_record(s, record, KIND_LINK_ACTIVE);
            put32(record + 32, s->input_client); put32(record + 36, s->input_node);
            put32(record + 40, s->input_port); put32(record + 44, s->link_global);
            int result = send_record(s, record);
            if (result < 0) fail(s, -result);
            else s->link_active_sent = true;
        }
    }
    if (s->stopping && !s->error) {
        if (pw_loop_update_timer(s->loop, s->timer, NULL, NULL, false) < 0)
            fail(s, EIO);
        destroy_link(s);
        if (pw_stream_disconnect(s->source) < 0) fail(s, EIO);
        if (!s->error && (s->dequeued != s->queued || s->queue_errors)) fail(s, EIO);
        if (!s->error) {
            unsigned char record[RECORD_BYTES];
            make_record(s, record, KIND_STOPPED);
            put64(record + 32, s->dequeued); put64(record + 40, s->queued);
            put64(record + 48, s->queue_errors); put64(record + 56, s->filled);
            int result = send_record(s, record);
            if (result < 0) fail(s, -result);
            else s->stopped = true;
        }
    }
    if (s->error) { report_error(s); return -s->error; }
    return s->stopped ? 1 : 0;
}
void lanvox_production_provider_destroy(struct lanvox_production_provider *s)
{
    if (!s) return;
    s->teardown = true;
    if (s->timer && s->loop) {
        (void)pw_loop_update_timer(s->loop, s->timer, NULL, NULL, false);
        pw_loop_destroy_source(s->loop, s->timer);
        s->timer = NULL;
    }
    destroy_link(s);
    if (s->source) {
        if (s->source_hook) spa_hook_remove(&s->source_listener);
        (void)pw_stream_disconnect(s->source);
        pw_stream_destroy(s->source);
    }
    for (unsigned i = 0; i < MAX_OBJECTS; ++i)
        clear_object(&s->objects[i]);
    if (s->registry) {
        if (s->registry_hook) spa_hook_remove(&s->registry_listener);
        pw_proxy_destroy((struct pw_proxy *)s->registry);
    }
    if (s->core) {
        if (s->core_hook) spa_hook_remove(&s->core_listener);
        (void)pw_core_disconnect(s->core);
    }
    if (s->context) pw_context_destroy(s->context);
    if (s->loop) {
        if (s->entered) pw_loop_leave(s->loop);
        pw_loop_destroy(s->loop);
    }
    if (s->control_fd >= 0) (void)close(s->control_fd);
    free(s);
}
