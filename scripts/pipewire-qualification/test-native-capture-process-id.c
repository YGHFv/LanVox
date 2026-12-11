/* Main-only constructor regression against the actual production translation
 * unit. Requires the unchanged strict installed profile and real PipeWire.
 * No native FD import, stream start, provider, authority or mock implementation.
 */
#include "../../apps/desktop/src-tauri/src/native/native-capture.c"
#include <assert.h>
#include <inttypes.h>
#include <sys/wait.h>

static void check_actual_constructor(void)
{
    const struct lvnc_config config = {
        .abi = LVNC_ABI, .source_node = 9u,
        .operation = 7u, .epoch = 11u, .reserved = {0u, 0u}
    };
    struct lvnc_owner *owner = lvnc_create(&config);
    assert(owner != NULL); /* actual profile_preflight/context/modules */
    assert(owner->node_props != NULL && owner->core_props != NULL);
    assert(!owner->transferred && owner->core == NULL && owner->stream == NULL);
    const char *pid = pw_properties_get(owner->node_props, PW_KEY_APP_PROCESS_ID);
    assert(pid != NULL && pid[0] >= '1' && pid[0] <= '9');
    assert(strspn(pid, "0123456789") == strlen(pid));
    char *end = NULL;
    errno = 0;
    uintmax_t value = strtoumax(pid, &end, 10);
    assert(errno == 0 && end != NULL && *end == '\0');
    assert(getpid() > 0 && value == (uintmax_t)getpid());
    assert(value != (uintmax_t)getppid()); /* never connector/parent PID */
    assert(strcmp(pw_properties_get(owner->node_props, PW_KEY_NODE_NAME), "lanvox-capture") == 0);
    assert(strcmp(pw_properties_get(owner->node_props, "lanvox.capture.operation"), "7") == 0);
    assert(strcmp(pw_properties_get(owner->node_props, "lanvox.capture.epoch"), "11") == 0);
    assert(strcmp(pw_properties_get(owner->node_props, PW_KEY_NODE_TARGET), "9") == 0);
    assert(owner->dequeued == 0 && owner->queued == 0 && owner->copied == 0);
    assert(owner->queue_errors == 0 && !owner->armed && !owner->started);
    lvnc_destroy(owner);
}

int main(void)
{
    /* Fork before any PipeWire initialization. Each process invokes the same
     * actual constructor independently, never supplies its expected PID to it.
     */
    pid_t child = fork();
    assert(child >= 0);
    if (child == 0) {
        check_actual_constructor();
        _exit(0);
    }
    int status = 0;
    pid_t waited;
    do {
        waited = waitpid(child, &status, 0);
    } while (waited < 0 && errno == EINTR);
    assert(waited == child && WIFEXITED(status) && WEXITSTATUS(status) == 0);
    check_actual_constructor();
    puts("native-capture-actual-constructor-process-id:parent-child-pass");
    return 0;
}
