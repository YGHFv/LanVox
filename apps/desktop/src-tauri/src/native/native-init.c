/* Opt-in C8e native initialization diagnostic; never production-approved.
 * Public native API only. One fresh executable, one thread, one context/core.
 * The NULL boundary terminates this process rather than guessing FD ownership.
 */
#define _GNU_SOURCE
#include "native-init.h"
#include <pipewire/pipewire.h>
#include <pipewire/loop.h>
#include <pipewire/global.h>
#include <pipewire/impl-module.h>
#include <errno.h>
#include <stdbool.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <stdint.h>
#include <stdio.h>
#include <limits.h>
#include <sys/syscall.h>
#include <spa/param/video/format-utils.h>

struct lanvox_native_init {
    struct pw_loop *loop;
    struct pw_context *context;
    struct pw_core *core;
    bool transferred;
    bool stream_profile;
    struct pw_properties *stream_core_properties;
    struct pw_properties *stream_node_properties;
    struct pw_stream *stream;
    struct spa_hook stream_hook, core_hook;
    bool stream_hook_added, core_hook_added, loop_entered;
    bool format_ok, stopping, slot_full, stream_started, quiesced;
    /* Immutable credit profile/thread selected before any stream exists. */
    bool credit_required, credit_armed;
    long credit_thread;
    int stream_error;
    uint64_t dequeued, queued, queue_errors, copied, full_drops;
    unsigned char pixels[3072];
};

static int inspect_module(void *data, struct pw_global *global)
{
    unsigned *count = data;
    if (!pw_global_is_type(global, PW_TYPE_INTERFACE_Module))
        return 0;
    struct pw_impl_module *module = pw_global_get_object(global);
    const struct pw_module_info *info = pw_impl_module_get_info(module);
    if (!info || !info->name ||
        strcmp(info->name, "libpipewire-module-protocol-native") != 0 ||
        *count != 0)
        return -EINVAL;
    *count = 1;
    return 0;
}

static int inspect_stream_module(void *data, struct pw_global *global)
{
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

static struct lanvox_native_init *create_profile(bool stream_profile)
{
    struct lanvox_native_init *owner = calloc(1, sizeof(*owner));
    if (!owner)
        return NULL;
    owner->stream_profile = stream_profile;
    pw_init(NULL, NULL);
    owner->loop = pw_loop_new(NULL);
    if (!owner->loop)
        goto fail;
    owner->context = pw_context_new(owner->loop, NULL, 0);
    if (!owner->context)
        goto fail;
    const struct pw_properties *properties = pw_context_get_properties(owner->context);
    const char *marker = pw_properties_get(properties, "lanvox.qualification");
    const char *daemon = pw_properties_get(properties, "core.daemon");
    const char *dbus = pw_properties_get(properties, "support.dbus");
    unsigned count = 0;
    if (!marker || strcmp(marker, stream_profile ? "c8f-client-stream-v1" : "c5-diagnostic-v1") != 0 ||
        !daemon || strcmp(daemon, "false") != 0 ||
        !dbus || strcmp(dbus, "false") != 0 ||
        pw_context_for_each_global(owner->context,
            stream_profile ? inspect_stream_module : inspect_module, &count) < 0 ||
        count != (stream_profile ? 3u : 1u))
        goto fail;
    return owner;

fail:
    lanvox_native_init_destroy(owner);
    return NULL;
}

struct lanvox_native_init *lanvox_native_init_create(void)
{
    return create_profile(false);
}

void lanvox_native_init_connect(struct lanvox_native_init *owner,
                               int remote_fd, int early)
{
    /* FD is already raw: even validation/property-allocation failure must exit
     * the process, with no generic cleanup or integer-based close. */
    if (!owner || !owner->context || owner->transferred || remote_fd < 0 ||
        (early != 0 && early != 1))
        _exit(81);
    owner->transferred = true;
    if (owner->stream_profile && early)
        _exit(81);
    struct pw_properties *properties;
    if (owner->stream_profile) {
        properties = owner->stream_core_properties;
        owner->stream_core_properties = NULL;
    } else {
        properties = pw_properties_new(PW_KEY_PROTOCOL,
            early ? "LanVox:NonexistentDiagnosticProtocol" : "PipeWire:Protocol:Native", NULL);
    }
    if (!properties)
        _exit(82);
    errno = 0;
    owner->core = pw_context_connect_fd(owner->context, remote_fd, properties, 0);
    int saved_errno = errno;
    /* Never inspect, use, close or reconstruct ownership of remote_fd again.
     * The expected NULL path has no log/IPC/allocator/destructor after native. */
    if (!owner->core)
        _exit(early && saved_errno == ENOTSUP ? 84 : 85);
    if (early)
        _exit(86);
}

void lanvox_native_init_disconnect(struct lanvox_native_init *owner)
{
    if (!owner || !owner->core || owner->stream || owner->loop_entered)
        _exit(87);
    if (owner->core_hook_added) {
        spa_hook_remove(&owner->core_hook);
        owner->core_hook_added = false;
    }
    struct pw_core *core = owner->core;
    owner->core = NULL;
    if (pw_core_disconnect(core) != 0)
        _exit(88);
}

void lanvox_native_init_destroy(struct lanvox_native_init *owner)
{
    if (!owner)
        return;
    /* A live or possibly transferred core must follow disconnect, or exit.
     * Prevent an accidental setup-cleanup call from substituting for it. */
    if (owner->core || owner->stream || owner->loop_entered)
        _exit(89);
    if (owner->stream_core_properties)
        pw_properties_free(owner->stream_core_properties);
    if (owner->stream_node_properties)
        pw_properties_free(owner->stream_node_properties);
    if (owner->context)
        pw_context_destroy(owner->context);
    if (owner->loop)
        pw_loop_destroy(owner->loop);
    free(owner);
    pw_deinit();
}

/* Stream candidate is compiled in this translation unit only: private owner
 * layout is never exported and the original six-record LVNI ABI is unchanged. */
#include "native-stream.inc"
