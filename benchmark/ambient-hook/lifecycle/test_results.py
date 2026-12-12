"""Validate the frozen Luna comparison without loading credentials or starting a sidecar."""
from copy import deepcopy
import unittest

import results


class LifecycleResults(unittest.TestCase):
    def test_schedule_and_provider_proof(self):
        rows,meta=results.load()
        results.verify(rows,meta)
        with self.assertRaisesRegex(ValueError,'environment'):
            results.verify(rows,{**meta,'profile':{**meta['profile'],'thinkingLevel':'high'}})
        with self.assertRaisesRegex(ValueError,'schedule'):
            results.verify(rows[1:]+[rows[1]],meta)
        missing=deepcopy(rows);missing[0]['trace']['echoes']-=1
        with self.assertRaisesRegex(ValueError,'provider evidence'): results.verify(missing,meta)
        wrong=deepcopy(rows)
        next(w for r in wrong if r['pass'] for w in r['wake'])['destination']='wrong'
        with self.assertRaisesRegex(ValueError,'destination'): results.verify(wrong,meta)

    def test_matched_comparison_and_extra_sentence(self):
        rows,meta=results.load();results.verify(rows,meta)
        stats=results.compare(rows)
        c,plus=({r['case']:r for r in rows if r['arm']==a} for a in results.exp.ARMS)
        for case in c:
            self.assertEqual(plus[case]['chars']-c[case]['chars'],len(results.exp.SENTENCE))
        shared={k for k in c if c[k]['pass'] and plus[k]['pass']}
        self.assertEqual(set(stats['common']),shared)
        for arm,grid in zip(results.exp.ARMS,(c,plus)):
            total=sum(r['trace']['visibleTokens']-sum(m['totalTokens'] for m in r['setup']+r['sources'])
                      for case,r in grid.items() if case in shared)
            self.assertEqual(stats['arms'][arm]['pairedTotal'],total)
        # Changing a failed sample's visible cost must not change the selection.
        modified=deepcopy(rows)
        for r in modified:
            if not r['pass']: r['trace']['visibleTokens']+=10**8
        self.assertEqual(stats['choice'],results.compare(modified)['choice'])

    def test_two_shared_successes_cannot_break_a_tie(self):
        rows,meta=results.load();results.verify(rows,meta)
        # Artificial tie where only the first two common tasks are counted.
        common=set(results.compare(rows)['common'][:2])
        for r in rows:
            if r['case'] not in common: r['pass']=False
        report=results.compare(rows)
        self.assertEqual((report['choice'],report['reason']),('C','keep-baseline'))


if __name__=='__main__': unittest.main()
