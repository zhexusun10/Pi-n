"""No model calls. Reject missing evidence, wrong effort or an incomplete pair."""
import hashlib
import json
import unittest

import api_profile
import lab
import results


class Evidence(unittest.TestCase):
    def test_openai_profile_requires_each_request_and_response(self):
        m=dict(provider='openai',model='gpt-6.2-sol',thinkingLevel='high',responseId='one')
        token=hashlib.sha256(b'one').hexdigest()
        records={token:dict(correct=True,echoed=True)}
        self.assertTrue(api_profile.matches(m,records))
        for bad in [dict(provider='openai-codex'),dict(model='other'),dict(responseId='two'),
                    dict(thinkingLevel='medium'),dict(providerThinkingLevel='low')]:
            self.assertFalse(api_profile.matches(m|bad,records))
        for bad in [dict(correct=False,echoed=True),dict(correct=True,echoed=None),dict(correct=True,echoed=False)]:
            self.assertFalse(api_profile.matches(m,{token:bad}))

    def test_watch_accounting_and_incomplete_schedule(self):
        rows=[json.loads(line) for line in (lab.HERE/'api-watch.jsonl').read_text(encoding='utf8').splitlines()]
        meta=json.loads((lab.HERE/'api-watch.meta.json').read_text(encoding='utf8'))
        jobs=[('S2','watch',i) for i in (1,2)]
        results.verify(rows,meta,jobs)
        self.assertEqual(results.summarize(rows)['wakeLowerBound'],0)
        for bad in (rows[:1],[rows[0],rows[0]]):
            with self.assertRaises(ValueError): results.verify(bad,meta,jobs)
        rows[1]['trace']['echoedHigh']-=1
        with self.assertRaises(ValueError): results.verify(rows,meta,jobs)


    def test_failed_recipient_is_not_free_or_paired(self):
        rows=[json.loads(line) for line in (lab.HERE/'workflows.jsonl').read_text(encoding='utf8').splitlines()]
        meta=json.loads((lab.HERE/'workflows.meta.json').read_text(encoding='utf8'))
        jobs=[tuple(job) for job in meta['jobs']]
        results.verify(rows,meta,jobs)
        totals=results.summarize(rows)
        self.assertEqual((totals['submittedWakes'],totals['measuredWakes']),(8,7))
        common={r['case'] for r in rows if r['pass'] and r['arm']=='slash'} & {
            r['case'] for r in rows if r['pass'] and r['arm']=='dialog'}
        self.assertEqual(common,{'issue','mail','deprecated'})
        self.assertEqual(totals['verified'],75)


if __name__=='__main__': unittest.main()
