#!/usr/bin/env python3
"""Called by main's original private bus/Xvfb runner, never installs/builds.

spawn_test remains original runner's process owner. This coordinator owns only
the exact source Popen and its wait. It never signals/waits a numeric helper PID.
"""
import array
import hashlib
import json
import os
from pathlib import Path
import selectors
import socket
import stat
import struct
import subprocess
import tempfile
import time

RECORD = struct.Struct('!4sHHQQ8s32s')
CASES = {'inflight-revoke': 2, 'stop-slot-contention': 2}
TESTS = {
    'inflight-revoke': 'linux_portal_request::tests::private_x11_parent_portal_production_inflight_revoke',
    'stop-slot-contention': 'linux_portal_request::tests::private_x11_parent_portal_production_stop_contention',
}

def require(ok, message):
    if not ok:
        raise RuntimeError(message)

def sha(path):
    value = hashlib.sha256()
    with path.open('rb') as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b''):
            value.update(block)
    return value.hexdigest()

def identity(pid):
    value = Path(f'/proc/{pid}/stat').read_text(encoding='utf-8')
    fields = value.rsplit(')', 1)[1].split()
    return {'pid': pid, 'starttime': int(fields[19])}

def installed(path, expected):
    require(path.is_absolute() and path.resolve(strict=True) == path, 'exact installed path required')
    for ancestor in (path, *path.parents):
        info = ancestor.lstat()
        require(not stat.S_ISLNK(info.st_mode) and info.st_uid == 0 and info.st_gid == 0 and not info.st_mode & 0o022,
                'installed root-owned non-writable ancestors required')
        if ancestor != path:
            require(stat.S_ISDIR(info.st_mode), 'installed ancestor directory required')
    info = path.lstat()
    require(stat.S_ISREG(info.st_mode) and info.st_nlink == 1 and stat.S_IMODE(info.st_mode) == 0o755,
            'installed single-link regular exact0755 required')
    require(path.is_file() and os.access(path, os.X_OK) and sha(path) == expected,
            'installed executable identity mismatch')

def record(magic, kind, payload=bytes(32)):
    return RECORD.pack(magic, 1, kind, 7, 11, bytes(8), payload)

def send(channel, data):
    require(channel.send(data, socket.MSG_DONTWAIT | socket.MSG_NOSIGNAL) == 64, 'whole fixture send required')

def receive(channel, deadline, magic, kind):
    with selectors.DefaultSelector() as selector:
        selector.register(channel, selectors.EVENT_READ)
        require(selector.select(max(0, deadline - time.monotonic())), 'fixture receive deadline')
    payload, ancillary, flags, _ = channel.recvmsg(65, socket.CMSG_SPACE(4096), socket.MSG_CMSG_CLOEXEC)
    for level, item, data in ancillary:
        if level == socket.SOL_SOCKET and item == socket.SCM_RIGHTS:
            descriptors = array.array('i')
            descriptors.frombytes(data[:len(data) - len(data) % descriptors.itemsize])
            for fd in descriptors:
                os.close(fd)
    require(not ancillary and not flags & (socket.MSG_TRUNC | socket.MSG_CTRUNC) and len(payload) == 64,
            'fixture record/ancillary invalid')
    actual_magic, version, actual_kind, op, epoch, reserved, body = RECORD.unpack(payload)
    require((actual_magic, version, actual_kind, op, epoch, reserved) == (magic, 1, kind, 7, 11, bytes(8)),
            'fixture exact phase identity required')
    require(time.monotonic() < deadline, 'late fixture record')
    return body

def coordinate(root, command, env, log, spawn_test, source_binary, source_sha, output,
               identity_module, installed_manifest):
    """Return original runner-owned test Popen; retain source receipts on failure.

    installed_manifest is produced by main after exact package audit/install and
    root-owned test copy. command contains only installed testbin + exact test
    filter. The manifest source_hashes bind full actual original/parent/helper/
    provider/codec/raw/tauri-config source closure, not just this script.
    """
    root = Path(root).resolve(strict=True)
    info = json.loads(Path(installed_manifest).read_text(encoding='utf-8'))
    require(info['production_approved'] is False and info['package_installed_audit_passed'] is True,
            'main installed-package audit required')
    require(info['source_hashes'] and all(len(value) == 64 for value in info['source_hashes'].values()),
            'full source identity manifest required')
    for name, expected in info['source_hashes'].items():
        path = root / name
        require(path.resolve(strict=True).is_relative_to(root) and sha(path) == expected,
                'source identity changed')
    testbin = Path(command[0]); helper = testbin.parent / 'lanvox-linux-capture-helper'
    require(testbin.parent == Path('/usr/lib/lanvox-qualification'), 'fixed ephemeral test directory')
    installed(testbin, info['test_sha256']); installed(helper, info['helper_sha256'])
    installed(Path('/usr/bin/lanvox-linux-capture-helper'), info['helper_sha256'])
    source_binary = Path(source_binary)
    installed(source_binary, source_sha)
    require(source_binary.parent == testbin.parent, 'source binary fixed test install directory')
    case = env['LANVOX_P1_CASE']; require(case in CASES, 'one finite inflight case required')
    require(command[1:] == [TESTS[case],
                           '--ignored', '--exact', '--test-threads=1', '--nocapture'],
            'one exact ignored inflight test required')
    output = Path(output)
    require(output.is_absolute() and output.parent.resolve(strict=True) == output.parent, 'owned output parent')
    output.mkdir(mode=0o700)
    runtime_parent = Path(env['RUNNER_TEMP'])
    require(runtime_parent.resolve(strict=True) == runtime_parent and runtime_parent.stat().st_uid == os.getuid()
            and not runtime_parent.stat().st_mode & 0o022, 'owned CI runtime parent')
    runtime = Path(tempfile.mkdtemp(prefix='lvp1-', dir=runtime_parent))
    home = output / 'home'; home.mkdir(mode=0o700)
    require(len(os.fsencode(runtime / 'lanvox-p1-fixture')) < 108, 'source socket path too long')
    config = output / 'source.conf'
    config.write_bytes((root / info['provider_config_source']).read_bytes())
    os.chmod(config, 0o400)
    require(sha(config) == info['provider_config_sha256'], 'provider config identity')
    bridge, passed_bridge = socket.socketpair(socket.AF_UNIX, socket.SOCK_SEQPACKET)
    control, passed_control = socket.socketpair(socket.AF_UNIX, socket.SOCK_SEQPACKET)
    for channel in (bridge, passed_bridge, control, passed_control):
        channel.setblocking(False)
    test_env = dict(env, LANVOX_STREAM_BRIDGE_FD=str(passed_bridge.fileno()),
                    LANVOX_STREAM_SOURCE_RUNTIME=str(runtime))
    source = None; test = None
    receipt = {'passed': False, 'production_approved': False, 'case': case, 'source_wait': False,
               'helper_wait_owned_by_original_owner': True, 'stage': 'test-prewarm',
               'runtime_directory': str(runtime), 'runtime_retained': True,
               'runtime_removal_verified': False}
    try:
        test = spawn_test(command, env=test_env, stdout=log, stderr=subprocess.STDOUT,
                          pass_fds=(passed_bridge.fileno(),))
        passed_bridge.close()
        require(receive(bridge, time.monotonic() + 10, b'LVPQ', 1) == bytes(32), 'actual test prepared')
        deadline = time.monotonic() + 30
        source_env = {'HOME': str(home), 'XDG_CONFIG_HOME': str(home), 'XDG_RUNTIME_DIR': str(runtime),
                      'PIPEWIRE_RUNTIME_DIR': str(runtime), 'PIPEWIRE_CONFIG_NAME': str(config),
                      'PIPEWIRE_DEBUG': '0', 'PATH': '/usr/bin:/bin', 'CI': 'true'}
        marker = os.urandom(16).hex()
        with (output / 'stderr.log').open('xb') as stderr:
            source = subprocess.Popen([str(source_binary), 'serve', str(os.getpid()), '7', '11', marker,
                                       str(passed_control.fileno()), str(config), str(runtime), str(CASES[case])],
                                      pass_fds=(passed_control.fileno(),), env=source_env,
                                      stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=stderr,
                                      close_fds=True)
            passed_control.close()
            receipt['stage'] = 'source-ready'
            ready = receive(control, min(deadline, time.monotonic() + 2), b'LVFS', 1)
            require(ready[8:] == bytes(24), 'source-ready exact payload')
            node, port = struct.unpack('!II', ready[:8])
            require(0 < node <= 0x7fffffff and port not in (0, 0xffffffff, node), 'actual source IDs')
            require(sha(Path(f'/proc/{source.pid}/exe')) == source_sha, 'actual source exec differs')
            before = identity(source.pid)
            libraries = identity_module.library_identity(source.pid, min(deadline, time.monotonic() + 2))
            require(before == identity(source.pid), 'source identity changed')
            receipt.update(source_pid=source.pid, source_sha256=source_sha, source_identity=before,
                           source_libraries=libraries, source_node=node, source_port=port)
            send(bridge, record(b'LVPQ', 2, ready))
            bind = receive(bridge, min(deadline, time.monotonic() + 4), b'LVPQ', 3)
            helper_pid, connector, op, epoch = struct.unpack('!IIQQ', bind[:24])
            require(bind[24:] == bytes(8) and connector == test.pid and helper_pid > 1
                    and helper_pid != connector and op > 0 and epoch > 0, 'actual original announcement')
            receipt.update(helper_pid_correlation=helper_pid, operation=op, epoch=epoch)
            require(sha(Path(f'/proc/{helper_pid}/exe')) == info['helper_sha256'], 'actual helper executable differs')
            helper_before = identity(helper_pid)
            helper_libraries = identity_module.library_identity(helper_pid, min(deadline, time.monotonic() + 2))
            require(helper_before == identity(helper_pid), 'actual helper identity changed')
            receipt.update(helper_process_identity=helper_before, helper_libraries=helper_libraries,
                           helper_executable_sha256=info['helper_sha256'])
            send(control, record(b'LVFS', 16, bind))
            link = receive(control, min(deadline, time.monotonic() + 2), b'LVFS', 2)
            require(link[16:] == bytes(16), 'link payload')
            send(bridge, record(b'LVPQ', 4, link))
            receipt['stage'] = 'actual-live-run'
            require(receive(bridge, deadline, b'LVPQ', 7) == bytes(32), 'terminal source arm request')
            # Source cannot infer success from a marker: request comes only
            # AFTER a real partial matching frame while original helper is Running.
            send(control, record(b'LVFS', 18))
            require(receive(control, min(deadline, time.monotonic() + 2), b'LVFS', 5) == bytes(32),
                    'source actual timer-disarm acknowledgment')
            send(bridge, record(b'LVPQ', 8))
            receipt['stage'] = 'original-helper-wait-async-cleanup'
            require(receive(bridge, min(deadline, time.monotonic() + 7), b'LVPQ', 5) == bytes(32),
                    'test requires original wait/async cleanup before source stop')
            send(control, record(b'LVFS', 17))
            stopped = receive(control, min(deadline, time.monotonic() + 2), b'LVFS', 3)
            counters = struct.unpack('!QQQQ', stopped)
            require(counters[0] == counters[1] and counters[2] == 0 and counters[3] <= counters[0],
                    'actual source queue balance')
            require(counters[3] >= 1, 'actual moving inflight source filled>=1')
            require(source.wait(timeout=max(0.001, deadline - time.monotonic())) == 0
                    and time.monotonic() < deadline, 'actual owned source wait0')
            require(control.recv(65) == b'', 'actual source EOF after wait')
            receipt.update(source_wait=True, source_exit=0, counters=dict(zip(
                ('dequeued', 'queued', 'queue_errors', 'filled'), counters)))
            send(bridge, record(b'LVPQ', 6, stopped))
            receipt.update(stage='complete', passed=True)
        return test
    finally:
        if source is not None and source.poll() is None:
            receipt['source_rescue_kill'] = True
            source.kill(); source.wait(timeout=2)  # exact owned Popen only
        for channel in (bridge, passed_bridge, control, passed_control):
            channel.close()
        (output / 'receipt.json').write_text(json.dumps(receipt, indent=2) + '\n', encoding='utf-8')

def validate_artifacts(output, test_output, test_pid, case):
    """Main's runner calls only after its exact test Popen exited normally0."""
    import re
    require(case in CASES, 'case')
    if isinstance(test_output, bytes):
        test_output = test_output.decode('utf-8', errors='strict')
    require(len(re.findall(r'^test result: ok\. 1 passed; 0 failed; 0 ignored;', test_output, re.M)) == 1,
            'exact one actual ignored test result required')
    require(re.findall(r'^production-inflight-case-complete:([^\r\n]+)$', test_output, re.M) == [case],
            'exact case completion required')
    pattern = (r'^production-inflight-receipt:case=([^;]+);op=(\d+);epoch=(\d+);helper=(\d+);'
               r'ready=(\d+);pong=(\d+);empty=(\d+);chunks=(\d+);submitted=(\d+);captures=(\d+);'
               r'partial_request=(\d+);generation=(\d+);raw_accepted=(\d+);stop_attempts=(\d+);'
               r'revoked_while_held=true;ready_elapsed_ms=(\d+);actual_wait=true;async_cleanup=true$')
    rows = re.findall(pattern, test_output, re.M)
    require(len(rows) == 1 and rows[0][0] == case, 'actual typed transition receipt required')
    op, epoch, helper, ready, pong, empty, chunks, submitted, captures, request, generation, raw_accepted, stop_attempts, elapsed = map(int, rows[0][1:])
    receipt = json.loads((Path(output) / 'receipt.json').read_text(encoding='utf-8'))
    require(receipt['passed'] is True and receipt['source_wait'] is True and receipt['source_exit'] == 0,
            'independent actual source wait required')
    require((op, epoch, helper) == (receipt['operation'], receipt['epoch'], receipt['helper_pid_correlation'])
            and helper != test_pid and ready == 1, 'original process/operation correlation')
    require(chunks >= 1 and request > 0 and generation == 1 and raw_accepted == 0
            and stop_attempts == 1 and (submitted, captures) == (0, 0),
            'real partial frame held then original revoke, no accepted submit, wait and cleanup required')
    if case == 'stop-slot-contention':
        pattern = (r'^production-stop-contention-evidence:case=stop-slot-contention;op=(\d+);epoch=(\d+);'
                   r'partial_request=(\d+);generation=(\d+);acquired=true;busy=1;busy_running=1;busy_revoked=1;'
                   r'poisoned=0;binding_entered=0;child_finished_before_release=true;released=true;'
                   r'holder_joined=true;rescue=false;reason=cancelled$')
        facts = re.findall(pattern, test_output, re.M)
        require(len(facts) == 1 and tuple(map(int, facts[0])) == (op, epoch, request, generation),
                'same operation actual busy/Running/revocation and wait-before-release required')
    require((Path(output) / 'stderr.log').stat().st_size <= 32768, 'source stderr postcheck bound')
