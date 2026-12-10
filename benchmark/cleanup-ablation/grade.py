"""Audit JSON tool results, evaluate fresh build artifacts and judge anonymized patches."""
from concurrent.futures import ThreadPoolExecutor
import json
from pathlib import Path
import re
import shutil
import statistics
import subprocess
import sys

from probe import CASES, git, probe
from run import FLAGS, HERE, SYSTEM, TASK, TOOLS, save, sha

ITEMS = ['wake', 'ownership', 'offline', 'regression', 'scope']
RUBRIC = ('Review an anonymous code submission for the supplied task. Return one JSON object. '
          'Give each of wake, ownership, offline, regression, scope either 4 or 0. Give 4 for a maintenance wake-up '
          'after all three request commits, retry-safe ownership, preserved synchronous offline cleanup, a regression '
          'that distinguishes asynchronous cleanup or stale ownership, and focused changes without unrelated churn, '
          'respectively. Include one short string reason per item in a separate reasons object. Judge only the diff.')


def events(path):
    with path.open() as f:
        for line in f:
            try:
                yield json.loads(line)
            except json.JSONDecodeError:
                if line.endswith('\n'):
                    raise


def audit(job):
    reads, matches, listed = set(), set(), set()
    calls, seen_models, levels, tools = {}, set(), set(), set()
    turns = 0
    sys_ok = False
    errors = []
    for ev in events(job/'events.jsonl'):
        msg = ev.get('message', {})
        if ev['type'] == 'message_end' and msg.get('role') == 'system':
            sys_ok = SYSTEM + git('show', 'HEAD:AGENTS.md', cwd=job/'src').decode().strip() in (
                '\n'.join(msg.get('sections', {}).values()) + '\n' + str(msg.get('content', '')))
            tools.update(t['name'] for t in msg.get('toolsAdded', []))
            if msg.get('sections', {}).get('project_context'):
                errors.append('unexpected automatic context')
        if ev['type'] == 'message_end' and msg.get('role') == 'assistant':
            turns += 1
            seen_models.add((msg.get('provider'), msg.get('model')))
            levels.add(msg.get('thinkingLevel'))
            if msg.get('stopReason') == 'error':
                errors.append('model transport error')
        if ev['type'] == 'tool_execution_start':
            calls[ev['toolCallId']] = ev['args']
        if ev['type'] != 'tool_execution_end' or ev.get('isError'):
            continue
        name = ev['toolName']
        args = calls[ev['toolCallId']]
        text = '\n'.join(c.get('text', '') for c in ev['result'].get('content', []))
        if name == 'read_source':
            reads.add(str(Path(args['path'])))
        if name == 'search_source':
            matches.update(m[1].removeprefix('./') for m in re.finditer(r'^([^\n:]+\.md):[0-9]+:', text, re.M))
        if name == 'list_files':
            listed.update(p.removeprefix('./') for p in text.splitlines() if p.endswith('.md'))
    assert sys_ok and tools == set(TOOLS.split(',')), (job.name, 'system context or tool mismatch', sys_ok, tools)
    assert turns and seen_models == {('zicc', 'gpt-6-luna')} and levels == {'high'} and not errors, (job.name, turns, seen_models, levels, errors)
    return dict(turns=turns, injected=['AGENTS.md'], explicit_md=sorted(p for p in reads if p.endswith('.md')),
                search_md=sorted(matches), listed_md=sorted(listed), read_files=len(reads))


def grade(job):
    access = audit(job)
    src = job/'src'
    patch = git('diff', '--cached', '--no-color', 'HEAD', '--', '.', ':(exclude)*.md', cwd=src).decode()
    anon = re.sub(r'^index [a-f0-9]+\.\.[a-f0-9]+[^\n]*\n', '', patch, flags=re.M)
    assert not any(s in anon for s in [str(job), 'eval-cond-', job.name])
    (job/'anonymous.diff').write_text(anon)
    grade_dir = job/'grading'
    grade_dir.mkdir(exist_ok=True)
    if not (grade_dir/'probes.json').exists():
        tree = grade_dir/'src'
        shutil.copytree(src, tree, ignore=shutil.ignore_patterns('.git'))
        # No worker receives this tree or its target directory.
        probe(tree, grade_dir/'target', grade_dir, isolated=True)
    automated = json.loads((grade_dir/'probes.json').read_text())
    if 'did not run' in automated['status'].values():
        raise RuntimeError(f'Inspect {grade_dir}/probe.log to distinguish compile failure from grader failure')
    if not (job/'judge.json').exists():
        cmd = ['pi', *FLAGS, '--no-tools', '--model', 'zicc/gpt-6.1-terra', '--thinking', 'medium', '--system-prompt', RUBRIC,
               TASK + '\nAnonymous diff follows.\n' + anon]
        with (job/'judge-events.jsonl').open('w') as out:
            subprocess.run(cmd, cwd=grade_dir, stdout=out, check=True, timeout=240)
        responses = [e['message'] for e in events(job/'judge-events.jsonl') if e['type'] == 'message_end' and e['message'].get('role') == 'assistant']
        msg = responses[-1]
        assert msg['model'] == 'gpt-6.1-terra' and msg['provider'] == 'zicc' and msg['stopReason'] == 'stop'
        text = ''.join(c['text'] for c in msg['content'] if c['type'] == 'text')
        judged = json.loads(text[text.index('{'):text.rindex('}')+1])
        assert all(type(judged[i]) is int and judged[i] in (0, 4) for i in ITEMS)
        save(job/'judge.json', judged)
    judged = json.loads((job/'judge.json').read_text())
    return dict(audit=access, auto=automated['points'], probes=automated['status'], judge={i: judged[i] for i in ITEMS},
                total=automated['points']+sum(judged[i] for i in ITEMS), **json.loads((job/'terminal.json').read_text()))


def main():
    output = Path(sys.argv[1]).resolve()
    lock = json.loads((output/'preregistration.json').read_text())
    for file, digest in lock['hashes'].items():
        assert sha((HERE/file).read_bytes()) == digest, file
    jobs = sorted((output/'workers').iterdir())
    with ThreadPoolExecutor(max_workers=3) as workers:
        records = dict(zip([j.name for j in jobs], workers.map(grade, jobs)))
    rows = [{**s, **records[s['id']]} for s in lock['schedule']]
    med = {c: statistics.median(r['total'] for r in rows if r['condition'] == c) for c in 'ABC'}
    keep = 'C'
    for c in 'BA':
        condition = [r for r in rows if r['condition'] == c]
        if (med[c] >= med[keep] + 2 and sum(all(r['probes'][n] == 'ok' for _, n, _ in CASES[:3]) for r in condition) >= 2
            and all(r['probes'][n] == 'ok' for _, n, _ in CASES[3:] for r in condition)):
            keep = c
    save(output/'scorecard.json', dict(registration=sha((output/'preregistration.json').read_bytes()), medians=med, keep=keep, rows=rows))
    print(med, keep)


if __name__ == '__main__':
    main()
