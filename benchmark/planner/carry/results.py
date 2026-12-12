"""Recount the locked Planner votes without running a model or executing the graphs."""
import argparse
import hashlib
import io
import json
from pathlib import Path
from statistics import mean
import subprocess

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
LOCK = '1057898c9a5232ea7d9158007e0a398d40c6e1cc1642f0c3dada5a14d551bfe0'
GOALS = '14c960a898934151821138b5b6dfffb416b16f0e58c5510ce35b7c8c48299774'


def checked(path, expected):
    # The frozen text files use LF; Git may check them out with CRLF.
    text = (HERE / path).read_text(encoding='utf-8')
    if hashlib.sha256(text.encode()).hexdigest() != expected:
        raise ValueError(f'SHA-256 mismatch: {path}')
    return text


def check_sources(goals, sources, expected):
    """Optionally reconstruct the original inputs.json in memory from local Git objects."""
    inputs = {}
    for case, source in sources.items():
        repo = ROOT / 'pi' if source['repo'] == 'pi' else ROOT
        paths = ''.join(f"{source['base']}:{source['prefix']}{name}\n" for name in source['blobs'])
        blobs = io.BytesIO(subprocess.check_output(
            ['git', '--no-lazy-fetch', '-C', repo, 'cat-file', '--batch'], input=paths.encode()))
        files = {}
        for name, oid in source['blobs'].items():
            header = blobs.readline().decode().split()
            if header[:2] != [oid, 'blob']:
                raise ValueError(f'Missing or unexpected Git blob: {case}/{name}')
            files[name] = blobs.read(int(header[2])).decode()
            blobs.readline()  # batch separator
        inputs[case] = {'goal': goals[case], 'files': files}
    text = json.dumps(inputs, ensure_ascii=False, indent=2) + '\n'
    if hashlib.sha256(text.encode()).hexdigest() != expected:
        raise ValueError('Historical snapshots do not reproduce fixtures/inputs.json')


def hits(ballots, tasks):
    """Check the witness against one task in this view, not the whole graph."""
    result = []
    for ballot in ballots:
        for finding in ballot['findings']:
            hit = finding['status'] == 'supported'
            if hit:
                quote = ' '.join(finding['quote'].split())
                task = tasks[finding['witness']]
                if not quote or quote not in ' '.join(task.split()):
                    raise ValueError(f"Unmatched quote in {ballot['call']}")
            result.append(hit)
    return result


def score(entry):
    whole = [vote['bits'] for vote in entry['whole']]
    strict = all(bits.startswith('111111') for bits in whole)
    upstream = {edge['from'] for edge in entry['graph']['edges']}
    tasks = {'up': {}, 'end': {}}
    passes = {'up': [], 'end': []}
    for node, votes in zip(entry['graph']['nodes'], entry['votes'], strict=True):
        side = 'up' if node['id'] in upstream else 'end'
        tasks[side][node['id']] = node['task']
        passes[side].extend(v['bits'] == '1111' for v in votes)
    up = hits(entry['bridge']['up'], tasks['up'])
    end = hits(entry['bridge']['end'], tasks['end'])
    # Each observed graph has one terminal node, two votes, and two questions per vote.
    if len(passes['end']) != 2 or len(up) != 4 or len(end) != 4:
        raise ValueError('Unexpected denominator in locked sample')
    node_votes = passes['up'] + passes['end']
    return dict(graph=strict, faults=sum(bits[6:].count('1') for bits in whole),
                task=mean(node_votes), nonterminal=mean(passes['up']), terminal=sum(passes['end']),
                joint=strict and all(node_votes), upstream=sum(up), downstream=sum(end),
                upstream_only=sum(a and not b for a, b in zip(up, end)))


def summarize(rows):
    # Rates are graph-weighted, not pooled over nodes. Other columns are counts.
    return {key: (mean if key in ('task', 'nonterminal') else sum)(r[key] for r in rows)
            for key in rows[0]}


def eligible(candidate, baseline):
    return (all(candidate['all'][k] > baseline['all'][k]
                and all(candidate[r][k] >= baseline[r][k] for r in ('one', 'two'))
                for k in ('terminal', 'downstream'))
            and all(candidate['all'][k] >= baseline['all'][k] for k in ('graph', 'nonterminal')))


def results(check_product=False, verify_sources=False):
    lock = json.loads(checked('score-lock.json', LOCK))
    plan = json.loads(checked('frozen.json', lock['frozen']))
    assignment = json.loads(checked('sealed.json', plan['commitment']))
    hashes = plan['hashes']
    for name in ['protocol.md', 'graph-score.md', 'task-score.md', 'transfer-score.md',
                 *(f'prompts/{arm}.md' for arm in plan['arms']),
                 *(f'fixtures/{key}.json' for key in ('checks', 'faults', 'gates', 'sources', 'titles'))]:
        checked(name, hashes[name])
    goals = json.loads(checked('fixtures/goals.json', GOALS))
    if check_product:
        checked(ROOT / 'backend/resources/prompts/planner.md', hashes['prompts/CARRY.md'])
    if verify_sources:
        sources = json.loads(checked('fixtures/sources.json', hashes['fixtures/sources.json']))
        check_sources(goals, sources, hashes['fixtures/inputs.json'])

    scores = {arm: {'one': [], 'two': []} for arm in plan['arms']}
    entries = lock['entries']
    for wave, order in zip(('one', 'two'), plan['orders'], strict=True):
        for case, tags in zip(order, assignment['waves'][wave], strict=True):
            if sorted(assignment['key'][t] for t in tags) != sorted(plan['arms']):
                raise ValueError(f'Unpaired plans: {case}/{wave}')
            for tag in tags:
                entry = entries.pop(tag)
                if entry['id'] != case:
                    raise ValueError(f'Wrong case: {tag}')
                scores[assignment['key'][tag]][wave].append(score(entry))
    if entries:
        raise ValueError('Unassigned plans')
    for waves in scores.values():
        waves['all'] = waves['one'] + waves['two']
    return {arm: {wave: summarize(rows) for wave, rows in waves.items()} for arm, waves in scores.items()}


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--check-product', action='store_true', help='compare the bundled prompt to CARRY')
    parser.add_argument('--check-sources', action='store_true', help='requires local Pi-n and pi Git history')
    args = parser.parse_args()
    data = results(args.check_product, args.check_sources)
    print('arm round', *data['BASE_G']['all'])
    for arm, waves in data.items():
        for wave, row in waves.items():
            print(arm, wave, *(f'{v:.1%}' if k in ('task', 'nonterminal') else v for k, v in row.items()))
    print('Eligible vs BASE_G:', *(arm for arm, waves in data.items() if eligible(waves, data['BASE_G'])))
