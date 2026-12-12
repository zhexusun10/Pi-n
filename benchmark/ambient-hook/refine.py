"""Compare the selected frozen text to its trace-driven revision. Same graders,
separate results. Run both arms on the same updated sidecar, never across builds.
"""
from analyze import compare, load
import run
import sys


if __name__=='__main__':
    rows,meta=load(run.HERE/'paired.jsonl')
    winner=compare(rows,meta)['winner']
    original=run.CANDIDATES[winner]
    if run.sha(run.HERE/original)!=meta['candidates'][winner]: raise ValueError('changed original')
    if any(run.sha(run.HERE/name)!=digest for name,digest in meta['harness'].items()):
        raise ValueError('changed tasks, grading or instrumentation')
    if '--check-route' in sys.argv:
        sys.argv.remove('--check-route')
        prior,verification=load(run.HERE/'transfer.jsonl')
        compare(prior,verification)
        if run.sha(run.HERE/'refined.zh.txt')!=verification['candidates'][winner+'+']:
            raise ValueError('changed revision')
        run.CANDIDATES={winner+'+':'refined.zh.txt',winner+'2':'checked.zh.txt'}
    else:
        run.CANDIDATES={winner:original,winner+'+':'refined.zh.txt'}
    run.main()
