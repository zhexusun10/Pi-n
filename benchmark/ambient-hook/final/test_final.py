"""Offline archive and exact handoff checks. No provider access."""
from copy import deepcopy
import json
import unittest

import final_run as f
import results_final as results


class Final(unittest.TestCase):
    def test_only_the_registered_sentence_changes(self):
        guide=f.guide('example-life')
        self.assertEqual(guide.count(f.life.SENTENCE),1)
        self.assertEqual(guide.replace(f.life.SENTENCE,''),f.guide('example'))
        historical=json.loads((f.PREVIOUS/'luna.meta.json').read_text(encoding='utf8'))
        self.assertEqual(f.metadata()['candidates']['example'],historical['candidates']['example'])

    def test_verified_pairs(self):
        rows,plan=results.load()
        results.verify(rows,plan)
        with self.assertRaisesRegex(ValueError,'incomplete schedule'): results.verify(rows[:-1],plan)
        with self.assertRaisesRegex(ValueError,'duplicate'): results.verify(rows[:-1]+rows[-2:-1],plan)
        broken=deepcopy(rows);broken[0]['trace']['echoes']-=1
        with self.assertRaisesRegex(ValueError,'provider'): results.verify(broken,plan)
        for row in rows:
            if row['pass'] and row['case']=='pickup':
                broken=deepcopy(rows);broken[rows.index(row)]['authorSeparated']=False
                with self.assertRaisesRegex(ValueError,'separation'): results.verify(broken,plan)
        report=results.compare(rows)
        shared=set.intersection(*({r['case'] for r in rows if r['pass'] and r['arm']==arm} for arm in f.ARMS))
        self.assertEqual(set(report['common']),shared)
        for arm in f.ARMS:
            matched=[r for r in rows if r['arm']==arm and r['case'] in shared]
            total=sum(r['trace']['visibleTokens']-sum(m['totalTokens'] for m in r['setup']+r['sources']) for r in matched)
            self.assertEqual(report['paired'][arm]['total'],total)

    def test_chinese_product_renders_winning_guide(self):
        rows,plan=results.load();results.verify(rows,plan)
        winner=results.compare(rows)['choice']
        folder='C:\\项目 甲\\$1\\ambient-hooks\\owner\\hook-123'
        dest=dict(definitionPath=folder+'\\hook.json',scriptsDirectory=folder+'\\scripts',
                  statusPath=folder+'\\hook-status.json',localData=folder+'\\localData',referenceDirectory=folder+'\\reference')
        for mode,separate in [(None,False),('direct',False),('direct',True),('compile',False)]:
            context=dest if not mode else dict(dest,currentRunId='original',currentMode=mode)
            form=(winner,'任务 $1 和 @@CURRENT@@。\n保持字面值。')+((True,) if separate else ())
            self.assertEqual(f.render(context,form),f.render(context,form,product=True))


if __name__=='__main__': unittest.main()
