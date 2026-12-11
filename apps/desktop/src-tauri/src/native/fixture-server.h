/* Opt-in C8f diagnostic ABI. production_approved=false. */
#ifndef LANVOX_C8F_FIXTURE_SERVER_H
#define LANVOX_C8F_FIXTURE_SERVER_H
#include <stdint.h>
struct lanvox_fixture_server;
/* Launcher owns runtime/config/exec identity and actual child wait. This module
 * neither spawns nor signals any PID. All calls stay on its creating thread.
 * config_file must match the absolute PIPEWIRE_CONFIG_NAME environment value;
 * runtime_dir must match PIPEWIRE_RUNTIME_DIR and XDG_RUNTIME_DIR (private0700).
 * control_fd is one fresh factory-created connected nonblocking SEQPACKET end,
 * >=3, ownership transfers only when create succeeds. Never stdin/stdout dup.
 * marker is exactly32 lowercase hex chars; helper must put it on core client
 * properties AND INPUT stream as "lanvox.fixture.marker", plus op decimal as
 * "lanvox.qualification.operation", app PID on BOTH Client and Node, INPUT
 * node.name="lanvox-c8f-input". Numeric correlation
 * is NOT process supervision authority. operation/epoch are nonzero.
 */
struct lanvox_fixture_server_options {
    int control_fd;
    const char *config_file;
    const char *runtime_dir;
    const char *marker;
    uint64_t operation;
    uint64_t epoch;
};
/* pw_init/pw_deinit belong to the single fresh-exec launcher. No hidden loop
 * thread is started here; PipeWire context still owns its native data loop. */
struct lanvox_fixture_server *lanvox_fixture_server_create(
    const struct lanvox_fixture_server_options *options);
/* Nonblocking iteration. 0=running;1=normal Stop processed;<0=sticky error.
 * Launcher must supply absolute monotonic deadline/alarm/PDEATHSIG and sleep
 * or poll between steps. No readiness inference from create/zero return. */
int lanvox_fixture_server_step(struct lanvox_fixture_server *server);
void lanvox_fixture_server_destroy(struct lanvox_fixture_server *server);
/* Fixed LVFS v1 records, exactly64bytes, network order; no ancillary accepted.
 * 0..3=LVFS,4..5=1,6..7=kind,8..15=operation,16..23=epoch;
 * bytes24..31 reserved zero. Payload32..63 (all unused fields zero).
 * Events: SourceReady=1 payload u32 source global node,output port at32/36;
 * LinkActive=2 payload u32 client,input node,input port,link at32/36/40/44;
 * Stopped=3 payload u64 successful-dequeue,queue-ok,queue-error,filled at32/40/48/56;
 * Error=4 payload u32 positive errno at32. Error is best-effort once, not join.
 * Commands: BindHelper=16 payload u32 actualOwnerHelperPID,actualConnectorPID
 * at32/36; can occur once ONLY after SourceReady; Stop=17 zero payload.
 * Secure PID must equal original connector PID (SO_PEERCRED at connect), NOT
 * helper PID after SCM_RIGHTS. helper PID additionally matches self-reported
 * app PID and marker on bound Client+Node. Parent sends Bind only after actual
 * Owner announces helper PID. No retries/rebind; recv EAGAIN alone is Pending.
 * No LVNI kinds or frame payloads. SourceReady is NOT capture/frame readiness.
 */
#endif
