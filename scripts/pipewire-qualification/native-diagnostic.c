/* Diagnostic only. NULL ownership is deliberately never guessed or reclaimed.
 * Each invocation is a short-lived child supervised by run-diagnostic.py.
 * Public PipeWire/SPA APIs only; no daemon, devices, streams or private structs.
 */
#define _GNU_SOURCE
#include <pipewire/pipewire.h>
#include <pipewire/loop.h>
#include <pipewire/global.h>
#include <pipewire/impl-module.h>
#include <errno.h>
#include <limits.h>
#include <signal.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <time.h>
#include <unistd.h>

static volatile sig_atomic_t errors_seen;

static void event(const char *name, int value)
{
    printf("{\"event\":\"%s\",\"value\":%d}\n", name, value);
    fflush(stdout);
}

static void die(int code)
{
    event("fatal", code);
    _exit(2); /* OS releases all child-owned resources, never guess FD ownership. */
}

static void command(char expected)
{
    char c;
    ssize_t n;
    do { n = read(STDIN_FILENO, &c, 1); } while (n < 0 && errno == EINTR);
    if (n != 1 || c != expected)
        die(20);
}

static void inert_io(void *data, int fd, uint32_t mask)
{
    (void)data; (void)fd; (void)mask;
    die(21); /* This registration must never dispatch. */
}

static void core_error(void *data, uint32_t id, int seq, int res, const char *message)
{
    (void)data; (void)id; (void)seq; (void)res; (void)message;
    errors_seen = 1; /* No IO, destroy, allocation or reentrant loop work here. */
}

static const struct pw_core_events core_events = {
    PW_VERSION_CORE_EVENTS,
    .error = core_error,
};

static int inspect_module(void *data, struct pw_global *global)
{
    unsigned *count = data;
    if (!pw_global_is_type(global, PW_TYPE_INTERFACE_Module))
        return 0;
    struct pw_impl_module *module = pw_global_get_object(global);
    const struct pw_module_info *info = pw_impl_module_get_info(module);
    if (!info || !info->name || strcmp(info->name, "libpipewire-module-protocol-native") != 0)
        return -EINVAL;
    ++*count;
    return 0;
}

static int64_t monotonic_ms(void)
{
    struct timespec now;
    if (clock_gettime(CLOCK_MONOTONIC, &now) != 0)
        die(22);
    return (int64_t)now.tv_sec * 1000 + now.tv_nsec / 1000000;
}

int main(int argc, char **argv)
{
    if (argc != 3)
        return 2;
    bool early = strcmp(argv[1], "early") == 0;
    bool late = strcmp(argv[1], "late") == 0;
    bool success = strcmp(argv[1], "success") == 0;
    bool halfclose = strcmp(argv[1], "halfclose") == 0;
    if (!early && !late && !success && !halfclose)
        return 2;
    char *end = NULL;
    errno = 0;
    long parsed = strtol(argv[2], &end, 10);
    if (errno || *end || parsed < 3 || parsed > INT_MAX)
        return 2;
    int input_fd = (int)parsed;
    alarm(12); /* Independent terminal bound if the parent disappears. */
    signal(SIGPIPE, SIG_IGN);
    const char marker[] = "LV-C5-PRECALL\n";
    if (send(input_fd, marker, sizeof(marker) - 1, MSG_NOSIGNAL) != (ssize_t)(sizeof(marker) - 1))
        die(23);

    pw_init(NULL, NULL);
    struct pw_loop *loop = pw_loop_new(NULL);
    if (!loop)
        die(24);
    struct pw_context *context = pw_context_new(loop, NULL, 0);
    if (!context)
        die(25);
    const struct pw_properties *effective = pw_context_get_properties(context);
    const char *config_marker = pw_properties_get(effective, "lanvox.qualification");
    const char *daemon = pw_properties_get(effective, "core.daemon");
    const char *dbus = pw_properties_get(effective, "support.dbus");
    if (!config_marker || strcmp(config_marker, "c5-diagnostic-v1") != 0 ||
        !daemon || strcmp(daemon, "false") != 0 || !dbus || strcmp(dbus, "false") != 0)
        die(26);
    unsigned module_count = 0;
    if (pw_context_for_each_global(context, inspect_module, &module_count) < 0 || module_count != 1)
        die(32);
    event("native_module_count", (int)module_count);
    /* No main-loop enter/iterate has occurred. Parent now records loaded ELF maps. */
    event("context_ready", 0);
    command('c');

    if (late) {
        struct spa_source *registration = pw_loop_add_io(loop, input_fd,
                SPA_IO_IN, false, inert_io, NULL);
        if (!registration)
            die(27);
        /* Keep this non-owning registration alive. Never destroy it after an
         * ambiguous NULL result: its integer may already be closed by native.
         * No dispatch in this case; process exit reclaims registration memory. */
    }
    struct pw_properties *properties = pw_properties_new(PW_KEY_PROTOCOL,
            early ? "LanVox:NonexistentDiagnosticProtocol" : "PipeWire:Protocol:Native", NULL);
    if (!properties)
        die(28);
    errno = 0;
    struct pw_core *core = pw_context_connect_fd(context, input_fd, properties, 0);
    int saved_errno = errno;
    /* Never read/write/close input_fd again, even on NULL. Its ownership is
     * exactly what this diagnostic observes externally. */
    event(core ? "connect_nonnull" : "connect_null", core ? 0 : saved_errno);

    if (early || late) {
        command('x');
        _exit(core ? 3 : 0);
    }
    if (!core)
        die(29);
    if (success) {
        command('d');
        int result = pw_core_disconnect(core);
        core = NULL;
        event("disconnected", result);
    } else {
        struct spa_hook listener = {0};
        pw_core_add_listener(core, &listener, &core_events, NULL);
        command('r'); /* Parent has shut down only the peer's write half. */
        int64_t deadline = monotonic_ms() + 2500;
        pw_loop_enter(loop);
        while (!errors_seen && monotonic_ms() < deadline) {
            int result = pw_loop_iterate(loop, 50);
            if (result < 0 && result != -EINTR) {
                pw_loop_leave(loop);
                die(30);
            }
        }
        pw_loop_leave(loop);
        if (!errors_seen)
            die(31);
        event("native_error", 1);
        command('d'); /* EOF must be observed before this explicit cleanup. */
        spa_hook_remove(&listener);
        int result = pw_core_disconnect(core);
        core = NULL;
        event("disconnected", result);
    }
    /* Context and loop stay alive until parent observes EOF while child lives. */
    command('x');
    pw_context_destroy(context);
    pw_loop_destroy(loop);
    pw_deinit();
    event("clean_exit", 0);
    return 0;
}
