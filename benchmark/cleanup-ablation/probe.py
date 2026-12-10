import io
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tarfile

BASE = 'ded95974cd25007625227f4c75f08024cdd5c09f'
FIX = '7c1be94de994ebf91ee3fbf693cccaaad034df14'
ROOT = Path(__file__).resolve().parents[2]
# Fixture from FIX, cases materialized verbatim under unique names in the grader.
# Tests run through the actual service / Runtime and the store on disk.
CASES = [
    ('detached_cleanup_service_tests', 'online_deletion_queues_files_and_recovers_cleanup_after_restart', 25),
    ('detached_cleanup_service_tests', 'deletion_supersedes_a_previously_selected_workspace_cleanup_task', 20),
    ('service_cache_tests', 'workspace_deletion_uses_backend_ownership_and_invalidates_every_affected_service', 15),
    ('service_cache_tests', 'workspace_deletion_rejects_active_runs_without_partially_removing_other_conversations', 5),
    ('cleanup_tests', 'deletion_and_cleanup_manifest_rollback_together_on_database_failure', 5),
    ('cleanup_tests', 'shared_node_sessions_survive_until_their_last_run_is_deleted', 5),
    ('cleanup_tests', 'committed_deletion_keeps_cleanup_on_failure_and_retries_after_restart', 5),
]


def git(*args, cwd=ROOT):
    return subprocess.check_output(['git', *args], cwd=cwd)


def export(commit, dest):
    dest.mkdir(parents=True)
    with tarfile.open(fileobj=io.BytesIO(git('archive', commit))) as snapshot:
        snapshot.extractall(dest, filter='data')


def inject(tree):
    for module, name, _ in CASES:
        path = f'backend/src/{module}.rs'
        source = git('show', f'{FIX}:{path}').decode()
        start = source.index(f'fn {name}()')
        end = source.index('\n}', start) + 2
        case = source[start:end].replace(f'fn {name}()', f'fn blind_probe_{name}()', 1)
        with (tree / path).open('a') as target:
            target.write(f'\n#[test]\n{case}\n')


def probe(tree, target, out, isolated=False):
    inject(tree)
    cmd = ['cargo', 'test', '--offline', '--locked', '--manifest-path', 'backend/Cargo.toml',
           '--no-default-features', '--features', 'fixture', '--lib', 'blind_probe_', '--', '--test-threads=1']
    if isolated:
        from trial_test import run_filtered
        r = run_filtered('blind_probe_', tree, target, out / 'tmp', 600)
    else:
        r = subprocess.run(cmd, cwd=tree, env={**os.environ, 'CARGO_TARGET_DIR': str(target)},
                           capture_output=True, text=True, timeout=600)
    (out / 'probe.log').write_text(r.stdout + r.stderr)
    cases = {name: re.search(r'::blind_probe_' + name + r' \.\.\. (ok|FAILED)$', r.stdout, re.M)
             for _, name, _ in CASES}
    statuses = {name: m[1] if m else 'did not run' for name, m in cases.items()}
    points = sum(w for _, n, w in CASES if statuses[n] == 'ok')
    record = dict(points=points, status=statuses, exit_code=r.returncode)
    (out / 'probes.json').write_text(json.dumps(record, indent=2) + '\n')
    return record


if __name__ == '__main__':
    run = Path(sys.argv[1]).resolve()
    for label, rev, expect in [('parent', BASE, 20), ('reference', FIX, 80)]:
        dest = run / 'calibration' / label
        export(rev, dest / 'src')
        result = probe(dest / 'src', run / 'calibration' / 'target', dest)
        print(label, result, flush=True)
        assert result['points'] == expect and 'did not run' not in result['status'].values()
