#!/usr/bin/env python3
"""Read-only post-install provenance binder. No build/install/privilege change."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import stat
import subprocess
import sys

def require(ok, message):
    if not ok:
        raise ValueError(message)

def sha(path):
    value = hashlib.sha256()
    with path.open('rb') as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b''):
            value.update(block)
    return value.hexdigest()

def artifact_record(path, target, test, repo):
    targets = {
        ('lanvox_desktop_lib', True): (['staticlib', 'cdylib', 'rlib'], 'src/lib.rs'),
        ('lanvox-production-source-qualification', False):
            (['bin'], 'src/bin/lanvox-production-source-qualification.rs'),
    }
    targets[('lanvox-production-noarm-qualification', False)] = (['bin'], 'src/bin/lanvox-production-noarm-qualification.rs')
    require((target, test) in targets, 'known qualification target required')
    kinds, source = targets[(target, test)]
    app = repo / 'apps/desktop/src-tauri'
    selected = set()
    for line in path.read_text(encoding='utf-8').splitlines():
        if not line.startswith('{'):
            continue  # actual lifecycle log also contains Cargo status/stderr
        row = json.loads(line)  # malformed Cargo JSON is a hard failure
        if row.get('reason') != 'compiler-artifact' or not row.get('executable'):
            continue
        if (row['target']['name'] == target and row['profile']['test'] is test
                and row['target']['kind'] == kinds and row['target']['crate_types'] == kinds
                and row['target']['src_path'] == (app / source).as_posix()
                and row.get('manifest_path') == (app / 'Cargo.toml').as_posix()
                and row['executable'] in row.get('filenames', [])):
            selected.add(row['executable'])
    require(len(selected) == 1, 'one exact compiler-artifact executable required: ' + target)
    return selected.pop()

def artifact(path, target, test, repo):
    result = Path(artifact_record(path, target, test, repo))
    require(result.is_absolute() and result.resolve(strict=True) == result and result.is_file(), 'artifact canonical file')
    return result

def installed(path, expected):
    require(path.resolve(strict=True) == path, 'installed canonical path')
    for ancestor in (path, *path.parents):
        value = ancestor.lstat()
        require(value.st_uid == value.st_gid == 0 and not stat.S_ISLNK(value.st_mode)
                and not value.st_mode & 0o022, 'installed root:root real trusted path')
        if ancestor != path:
            require(stat.S_ISDIR(value.st_mode), 'installed ancestor directory')
    value = path.lstat()
    require(stat.S_ISREG(value.st_mode) and value.st_nlink == 1 and stat.S_IMODE(value.st_mode) == 0o755,
            'installed regular single-link exact0755')
    require(sha(path) == expected, 'installed executable bytes differ')

def main():
    parser = argparse.ArgumentParser()
    for field in ('repo', 'qualified', 'source-identity', 'test-build-json', 'source-build-json', 'output'):
        parser.add_argument('--' + field, type=Path, required=True)
    parser.add_argument("--noarm-build-json", type=Path)
    args = parser.parse_args()
    require(sys.platform == 'linux' and os.geteuid() != 0, 'actual nonroot Linux post-install verification required')
    root = args.repo.resolve(strict=True)
    require(Path(subprocess.check_output(['git', 'rev-parse', '--show-toplevel'], cwd=root, text=True).strip()).resolve() == root,
            'actual source checkout root')
    qualified = json.loads(args.qualified.read_text(encoding='utf-8'))
    # Re-run actual installed package checks, including dpkg/deb/config bytes,
    # rather than accepting a hand-written success boolean.
    subprocess.run([sys.executable, '-B', str(root / 'scripts/check-linux-capture-installed.py'),
                    str(args.qualified.resolve(strict=True))], check=True)
    test = artifact(args.test_build_json, 'lanvox_desktop_lib', True, root)
    source = artifact(args.source_build_json, 'lanvox-production-source-qualification', False, root)
    noarm = artifact(args.noarm_build_json, 'lanvox-production-noarm-qualification', False, root) if args.noarm_build_json else None
    helper_sha = qualified['files']['usr/bin/lanvox-linux-capture-helper']['sha256']
    fixed = Path('/usr/lib/lanvox-qualification')
    installed(fixed / 'lanvox-production-tests', sha(test))
    installed(fixed / 'lanvox-production-source-qualification', sha(source))
    installed(fixed / 'lanvox-linux-capture-helper', helper_sha)
    installed(Path('/usr/bin/lanvox-linux-capture-helper'), helper_sha)
    if noarm is not None:
        installed(fixed / 'lanvox-production-noarm-qualification', sha(noarm))
    tracked = subprocess.check_output(['git', 'ls-files', '--stage', '-z'], cwd=root)
    sources = {}; index = {}
    for row in tracked.split(b'\0'):
        if not row:
            continue
        meta, rawname = row.split(b'\t', 1)
        mode, blob, stage = meta.decode('ascii').split()
        name = os.fsdecode(rawname)
        require(stage == '0' and mode in {'100644', '100755'}, 'regular stage0 source index required')
        path = root / name
        require(path.resolve(strict=True).is_relative_to(root) and not path.is_symlink() and path.is_file(), 'tracked real source file')
        sources[name] = sha(path); index[name] = {'mode': mode, 'blob': blob}
    required = ['apps/desktop/src-tauri/src/production_live_qualification_test.rs',
                'apps/desktop/src-tauri/src/native/production-provider.c',
                'scripts/pipewire-qualification/coordinate-positive.py',
                'scripts/pipewire-qualification/production-source.conf',
                'apps/desktop/src-tauri/src/production_helper.rs',
                'apps/desktop/src-tauri/src/production_parent_driver.rs',
                'crates/lanvox-video/src/linux_raw_capture.rs']
    if noarm is not None:
        required += ['apps/desktop/src-tauri/src/bin/lanvox-production-noarm-qualification.rs',
                     'apps/desktop/src-tauri/src/production_noarm_parent.rs',
                     'apps/desktop/src-tauri/src/production_noarm_wire.rs',
                     'apps/desktop/src-tauri/src/production_noarm_qualification_test.rs',
                     'scripts/pipewire-qualification/coordinate-noarm.py']
    require(all(name in sources for name in required), 'qualification closure must be tracked/indexed in isolated source')
    require(args.source_identity.is_file(), 'main package full source-identity.json required')
    package_sources = json.loads(args.source_identity.read_text(encoding='utf-8'))
    require(set(package_sources) == {'schema', 'files'} and package_sources['schema'] == 1
            and isinstance(package_sources['files'], list), 'exact package source schema1 required')
    expected_sources = {}
    for row in package_sources['files']:
        require(isinstance(row, dict) and set(row) == {'path', 'sha256', 'index_blob', 'mode'},
                'exact package source record required')
        name = row['path']
        require(isinstance(name, str) and name not in expected_sources, 'unique package source path')
        expected_sources[name] = row
    require(set(expected_sources) == set(sources), 'package/current source path sets differ')
    for name, digest in sources.items():
        require(expected_sources[name] == {'path': name, 'sha256': digest,
                'index_blob': index[name]['blob'], 'mode': index[name]['mode']},
                'package/current source bytes or index differ: ' + name)
    report = {'schema': 1, 'production_approved': False, 'package_installed_audit_passed': True,
              'qualified_json_sha256': sha(args.qualified), 'deb_sha256': qualified['deb_sha256'],
              'source_identity_sha256': sha(args.source_identity),
              'test_binary': str(fixed / 'lanvox-production-tests'), 'test_sha256': sha(test),
              'source_binary': str(fixed / 'lanvox-production-source-qualification'), 'source_sha256': sha(source),
              'helper_sha256': helper_sha, 'provider_config_source': 'scripts/pipewire-qualification/production-source.conf',
              'provider_config_sha256': sources['scripts/pipewire-qualification/production-source.conf'],
              'test_build_json_sha256': sha(args.test_build_json), 'source_build_json_sha256': sha(args.source_build_json),
              'git_head': subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=root, text=True).strip(),
              'source_hashes': sources, 'source_index': index}
    if noarm is not None:
        report.update(noarm_binary=str(fixed / 'lanvox-production-noarm-qualification'),
                      noarm_sha256=sha(noarm), noarm_build_json_sha256=sha(args.noarm_build_json))
    with args.output.open('x', encoding='utf-8') as stream:
        json.dump(report, stream, indent=2); stream.write('\n')

if __name__ == '__main__':
    main()
