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

struct lanvox_native_init {
    struct pw_loop *loop;
    struct pw_context *context;
    struct pw_core *core;
    bool transferred;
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

struct lanvox_native_init *lanvox_native_init_create(void)
{
    struct lanvox_native_init *owner = calloc(1, sizeof(*owner));
    if (!owner)
        return NULL;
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
    if (!marker || strcmp(marker, "c5-diagnostic-v1") != 0 ||
        !daemon || strcmp(daemon, "false") != 0 ||
        !dbus || strcmp(dbus, "false") != 0 ||
        pw_context_for_each_global(owner->context, inspect_module, &count) < 0 ||
        count != 1)
        goto fail;
    return owner;

fail:
    lanvox_native_init_destroy(owner);
    return NULL;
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
    struct pw_properties *properties = pw_properties_new(PW_KEY_PROTOCOL,
        early ? "LanVox:NonexistentDiagnosticProtocol" : "PipeWire:Protocol:Native",
        NULL);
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
    if (!owner || !owner->core)
        _exit(87);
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
    if (owner->core)
        _exit(89);
    if (owner->context)
        pw_context_destroy(owner->context);
    if (owner->loop)
        pw_loop_destroy(owner->loop);
    free(owner);
    pw_deinit();
}
