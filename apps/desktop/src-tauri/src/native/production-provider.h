/* Independent P1 test provider, not capture authority or a product helper.
 * The original private server mechanisms are reused without changing C8f.
 * Actual input node must be lanvox-capture with exact internally minted
 * lanvox.capture.operation/epoch, original source target, helper app PID and
 * immutable connector secure PID. No diagnostic marker is required on input.
 * Source-only marker/7/11 coordinate this factory and never become LXCT labels.
 * BindHelper payload adds production op@40/epoch@48; both nonzero.
 * TerminalArm18 requires actual original test positive predicates, then this
 * source thread disarms timer and ACK5. It permits later input/link removal
 * only, never source-node/source-port loss, and never certifies parent wait.
 */
/* Independent finite P1 provider ABI. production_approved=false. */
#ifndef LANVOX_P1_PROVIDER_H
#define LANVOX_P1_PROVIDER_H
#include <stdint.h>
struct lanvox_production_provider;
/* Original creating thread only. Config/runtime remain exact private owned
 * server inputs. control_fd is its own factory SEQPACKET endpoint>=3; ownership
 * transfers only after create success. Marker tags source objects only; input
 * production properties are checked by actual operation/epoch/PIDs/target.
 */
struct lanvox_production_provider_options {
    int control_fd;
    const char *config_file;
    const char *runtime_dir;
    const char *marker;
    uint64_t operation;
    uint64_t epoch;
    uint32_t mode; /*1 static;2 BGRx256x128;3 RGBx256x128*/
};
/* pw_init/pw_deinit belong to the single fresh-exec launcher. No hidden loop
 * thread is started here; PipeWire context still owns its native data loop. */
struct lanvox_production_provider *lanvox_production_provider_create(
    const struct lanvox_production_provider_options *options);
/* Nonblocking iteration. 0=running;1=normal Stop processed;<0=sticky error.
 * Launcher must supply absolute monotonic deadline/alarm/PDEATHSIG and sleep
 * or poll between steps. No readiness inference from create/zero return. */
int lanvox_production_provider_step(struct lanvox_production_provider *server);
void lanvox_production_provider_destroy(struct lanvox_production_provider *server);
/* Source control: LVFS/v1 fixed64BE header op7/epoch11, reserved24..31zero.
 * SourceReady1: node32,port36; LinkActive2:client32,inputnode36,port40,link44.
 * Stopped3:u64 dequeued32,queued40,errors48,filled56; Error4:errno32.
 * BindHelper16: helperPID32, original connectorPID36, actual production
 * operation u64@40 and epoch u64@48; reserved56..63zero, nonzero exact labels.
 * Source registry requires connector SO_PEERCRED and helper app PID; labels
 * correlate only, never authorize signalling/waiting or capture.
 * TerminalArm18: allzero payload, once after actual LinkActive. Original
 * source thread disarms timer and ACK5(allzero). It permits expected input/link
 * teardown only. Source-node/port loss always fails; no parent wait is inferred.
 * Stop17:allzero; performs actual source teardown and emits Stopped3 once.
 * LVPQ/v1 is separate test coordinator magic with same7/11 header:
 * Prepared1,SourceReady2,HelperBound3(same Bind payload),LinkActive4,
 * StopSource5,SourceWait6(actual coordinator-owned wait0 only),TerminalArm7,
 * TerminalAck8. No pixel/FD payload, unknown/ancillary/truncation all rejected.
 */
#endif
