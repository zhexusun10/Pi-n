"""Prepare three independent text-only conditions, run workers, and preserve private evidence."""
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import random
import signal
import subprocess
import sys
import time
import uuid

from probe import BASE, FIX, CASES, export, git, probe

HERE = Path(__file__).resolve().parent
PLAN = (HERE / 'protocol.md').read_text()
TASK = next(line[2:] for line in PLAN.splitlines() if line.startswith('> '))
MINIMAL = 'Run only the smallest targeted test for the change. Record notable user-visible changes under Unreleased in CHANGELOG.md.\n'
TOOLS = 'list_files,search_source,read_source,replace_text,create_file,test_case'
FLAGS = ['--mode', 'json', '-p', '--no-session', '--no-approve', '--no-context-files', '--no-extensions', '--no-skills',
         '--no-mcp', '--no-prompt-templates', '--no-themes', '--agent-dir', str(Path.home() / '.pi/agent')]
SYSTEM = 'Fix the requested repository issue. Use the file tools to inspect and modify the checkout, and test_case for focused Rust verification. Each search is rooted at the checkout.\n\nRepository instructions (AGENTS.md):\n'


def save(path, value):
    path.write_text(json.dumps(value, ensure_ascii=False, indent=2) + '\n')


def sha(data):
    return hashlib.sha256(data).hexdigest()


def prepare(job, condition):
    src = job / 'src'
    export(BASE, src)
    if condition != 'A':
        storage = (src / 'docs/architecture/storage.md').read_text()
        for p in src.rglob('*.md'):
            name = p.relative_to(src).as_posix()
            if (name.startswith('docs/') and name != 'docs/user-guide.md' or
                name in ['backend/AGENTS.md', 'engine/AGENTS.md', 'engine/README.md', 'benchmark/README.md', 'CONTRIBUTING.md']):
                if condition != 'B' or name != 'backend/AGENTS.md':
                    p.unlink()
        instructions = MINIMAL
        if condition == 'B':
            (src / 'docs/architecture/storage.md').write_text('## Workspace removal transaction\n' +
                storage.split('## Workspace removal transaction\n', 1)[1].split('\n## ', 1)[0])
            instructions += '\nSee docs/architecture/storage.md for workspace removal and backend/AGENTS.md for runtime invariants.\n'
        (src / 'AGENTS.md').write_text(instructions)
    git('init', '-q', '-b', 'trial', cwd=src)
    git('add', '-f', '.', cwd=src)
    git('-c', 'user.name=Experiment', '-c', 'user.email=trial@localhost', '-c', 'commit.gpgsign=false',
        'commit', '-qm', 'Trial input', cwd=src)
    assert not git('status', '--porcelain', cwd=src)
    manifest = {a.split('\t')[1]: a.split('\t')[0] for a in git('ls-tree', '-r', 'HEAD', cwd=src).decode().splitlines()}
    return manifest


def worker(job):
    src = job / 'src'
    cmd = ['pi', *FLAGS, '--model', 'zicc/gpt-6-luna', '--thinking', 'high', '--no-builtin-tools',
           '-e', str(HERE / 'tools.ts'), '--tools', TOOLS, '--system-prompt', SYSTEM + (src / 'AGENTS.md').read_text(), TASK]
    env = {**os.environ, 'EVAL_TEST_DRIVER': str(HERE / 'trial_test.py'), 'EVAL_PYTHON': sys.executable}
    start = time.monotonic()
    with (job / 'events.jsonl').open('w') as out, (job / 'stderr.log').open('w') as err:
        p = subprocess.Popen(cmd, cwd=src, env=env, stdout=out, stderr=err, start_new_session=True)
        try:
            p.wait(timeout=600)
            timeout = False
        except subprocess.TimeoutExpired:
            os.killpg(p.pid, signal.SIGKILL)
            p.wait()
            timeout = True
    elapsed = round(time.monotonic() - start, 1)
    save(job / 'terminal.json', dict(seconds=elapsed, timeout=timeout, exit=p.returncode))
    git('add', '-A', cwd=src)
    (job / 'candidate.patch').write_bytes(git('diff', '--cached', '--binary', 'HEAD', cwd=src))
    print(job.name, elapsed, 'timeout' if timeout else p.returncode, flush=True)


def main():
    output = Path(sys.argv[1]).resolve()
    os.umask(0o077)
    for label, rev, expected in [('parent', BASE, 20), ('reference', FIX, 80)]:
        d = output / 'calibration' / label
        if not (d / 'probes.json').exists():
            export(rev, d / 'src')
            probe(d / 'src', output / 'calibration' / 'target', d)
        record = json.loads((d / 'probes.json').read_text())
        assert len(record['status']) == len(CASES) and record['points'] == expected
        assert 'did not run' not in record['status'].values()
    inputs = {k: sha((HERE / k).read_bytes()) for k in ['protocol.md', 'tools.ts', 'probe.py', 'run.py', 'trial_test.py', 'grade.py']}
    rng = random.Random(913807)
    schedule, manifests = [], {}
    for block in range(1, 4):
        for cond in rng.sample(list('ABC'), 3):
            opaque = uuid.uuid4().hex[:12]
            job = output / 'workers' / opaque
            files = prepare(job, cond)
            if cond in manifests:
                assert manifests[cond] == files
            manifests[cond] = files
            schedule.append(dict(id=opaque, block=block, condition=cond, commit=git('rev-parse', 'HEAD', cwd=job/'src').decode().strip()))
    for cond in 'BC':
        diff = [p for p in set(manifests[cond]) | set(manifests['A']) if manifests[cond].get(p) != manifests['A'].get(p)]
        assert diff and all(p.endswith('.md') for p in diff)
    lock = output / 'preregistration.json'
    with lock.open('x') as f:
        json.dump(dict(created=datetime.now(timezone.utc).isoformat(), hashes=inputs, schedule=schedule, task=TASK), f, indent=2)
    print('Registration', sha(lock.read_bytes()), flush=True)
    for block in range(1, 4):
        with ThreadPoolExecutor(max_workers=3) as pool:
            list(pool.map(worker, [output/'workers'/row['id'] for row in schedule if row['block'] == block]))
    print('Workers settled', flush=True)


if __name__ == '__main__':
    main()
