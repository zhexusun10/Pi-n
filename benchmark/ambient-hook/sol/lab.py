"""Dedicated OpenAI process for the Sol trials. Keep the frozen Luna harness intact."""
from concurrent.futures import ThreadPoolExecutor, as_completed
from pathlib import Path
import hashlib
import json
import os
import sys

HERE = Path(__file__).resolve().parent
BENCH = HERE.parent
ROOT = BENCH.parents[1]
sys.path.insert(0, str(BENCH))


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


PROFILE = {'model':'openai/gpt-6.2-sol', 'thinkingLevel':'high'}
BINARY = json.loads((BENCH/'explicit.meta.json').read_text(encoding='utf8'))['binary']


def configure():
    # The frozen modules bind profile constants at import. Set them once, before
    # importing any of those consumers, in this isolated CLI process only.
    if any(m in sys.modules for m in ('observe', 'run', 'program')):
        raise RuntimeError('launch this experiment as a separate process')
    import sidecar
    sidecar.PROVIDER, sidecar.MODEL = PROFILE['model'].split('/')
    sidecar.LEVEL = PROFILE['thinkingLevel']
    sidecar.PROFILE = PROFILE.copy()
    import run, program
    run.Observed = program.Localized
    program.observe.tool_tag = program.reference_tag
    return run


def fingerprints(extra):
    files = [BENCH/n for n in ('sidecar.py','run.py','cases.py','observe.py','program.py','render.mjs')]
    files += [ROOT/'src/services'/n for n in ('ambientHook.ts','ambientHookMessage.ts','ambientHook.zh.txt')]
    files += [HERE/'lab.py',*extra]
    return {p.relative_to(ROOT).as_posix():sha(p) for p in files}


def measure(stem, jobs, workers, one, extra):
    binary = Path(os.environ['AMBIENT_BENCH_BINARY']).resolve(strict=True)
    if sha(binary) != BINARY:
        raise RuntimeError('wrong binary for the registered experiment')
    out = HERE/(stem+'.jsonl')
    meta = dict(profile=PROFILE,binary=BINARY,inputs=fingerprints(extra),jobs=jobs,workers=workers)
    with out.with_suffix('.meta.json').open('x',encoding='utf8') as file:
        json.dump(meta,file,ensure_ascii=False,indent=2)
    with out.open('x',encoding='utf8') as file, ThreadPoolExecutor(max_workers=workers) as pool:
        pending = [pool.submit(one,*job) for job in jobs]
        invalid = False
        for future in as_completed(pending):
            if future.cancelled(): continue
            result = future.result()
            file.write(json.dumps(result,ensure_ascii=False)+'\n'); file.flush()
            print(*(result[k] for k in ('arm','case','rep','stage','seconds')),result.get('error',''),flush=True)
            if (result['stage'] in ('profile','setup') or not result.get('trace',{}).get('profileOK')
                    or result.get('error')=='profile-unavailable' or meta['inputs']!=fingerprints(extra)):
                invalid = True
                for task in pending: task.cancel()
        if invalid: raise RuntimeError('invalid profile, setup, or changed inputs; withhold comparison')
