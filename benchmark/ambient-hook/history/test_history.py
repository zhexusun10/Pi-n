"""Offline tests only. No live sidecar or account required."""
from copy import deepcopy
from hashlib import sha256
import unittest

import experiment_history as trial
import results_history as results


class History(unittest.TestCase):
    def test_only_tool_choice_varies(self):
        prefix = trial.guide('read')
        for arm, phrase in trial.ARMS.items():
            candidate = trial.guide(arm)
            self.assertEqual(candidate.count(phrase), 1)
            self.assertEqual(candidate.replace(phrase, trial.ARMS['read']), prefix)
            self.assertIn('不要读取含令牌的 connection.json 或发送测试事件', candidate)

    def test_observation_needs_correlated_fields(self):
        def call(key, tool, **args):
            return dict(role='assistant', content=[dict(type='toolCall', name=tool, id=key, arguments=args)])

        def result(key, text, error=False):
            return dict(role='toolResult', toolCallId=key, content=[dict(type='text', text=text)], isError=error)

        full = '{"status": "active",\n"defaultTarget":"existing"}'
        msgs = [call('r', 'read', path='hook-status.json'), result('wrong', full),
                result('r', '{"status":"active"}'), call('g', 'bash', command='grep -E status hook-status.json'),
                result('g', full, error=True), call('b', 'bash', command='rg . hook-status.json'), result('b', full)]
        probe = trial.receipt_probe(msgs, 'existing')
        self.assertEqual(probe['observedBy'], ['grep'])
        self.assertEqual(probe['statusTools'], {'grep': 2, 'read': 1, 'errors': 1})
        self.assertFalse(trial.receipt_probe(msgs, 'current')['observedBy'])
        self.assertTrue(trial.receipt_probe([result('q', 'other-id')], None, 'other-id')['foreignShown'])

    def test_transport_cannot_hide_a_reply(self):
        stub = dict(provider='openai', model='gpt-6-luna', thinkingLevel='max', stopReason='error',
                    errorMessage='Connection error.', content=[], usage=dict(totalTokens=0))
        self.assertTrue(trial.transport_stub(stub))
        for change in [dict(model='different'), dict(thinkingLevel='low'), dict(responseId='r'),
                       dict(content=[dict(type='text', text='x')]), dict(usage=dict(totalTokens=1)),
                       dict(stopReason='stop'), dict(errorMessage='')]:
            self.assertFalse(trial.transport_stub(stub | change))

    def test_archive_and_choice(self):
        rows, plan = results.load()
        results.verify(rows, plan, strict=True)
        changed = deepcopy(plan)
        changed['inputs']['src/services/ambientHook.ts'] = 'changed'
        with self.assertRaisesRegex(ValueError, 'inputs'):
            results.verify(rows, changed, strict=True)
        with self.assertRaisesRegex(ValueError, 'incomplete'):
            results.verify(rows[:-1], plan)
        broken = deepcopy(rows)
        broken[0]['trace']['verified'] -= 1
        with self.assertRaisesRegex(ValueError, 'provider'):
            results.verify(broken, plan)
        broken = deepcopy(rows)
        next(r for r in broken if r['pass'] and r['case'] in trial.TARGETS)['probe']['observedBy'] = []
        with self.assertRaisesRegex(ValueError, 'status evidence'):
            results.verify(broken, plan)
        report = results.compare(rows)
        self.assertEqual(set(report['extraRead']), set(trial.EXTRA))
        self.assertEqual(report['audit']['verified'], report['audit']['requests'])
        self.assertEqual(report['audit']['transportStubs'], 0)
        choice = report['choice']
        self.assertEqual(choice, 'read')
        self.assertEqual(sha256(trial.guide(choice).encode()).hexdigest(), plan['candidates']['read'])


if __name__ == '__main__':
    unittest.main()
