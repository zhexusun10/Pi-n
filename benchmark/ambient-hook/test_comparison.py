"""Local checks only; no sidecars or provider calls."""
import unittest
from pathlib import Path

from analyze import compare, load
from cases import CASES, TRANSFER
from observe import tool_tag
from run import HERE, PROFILE, schedule, sha


def fixture():
    jobs=list(schedule(CASES,'AB',2))
    metadata={'profile':PROFILE, 'jobs':jobs,'candidates':dict(A='a',B='b')}
    rows=[]
    for arm,case,rep in jobs:
        usage={'totalTokens':100 if arm=='A' else 90,'input':55,'output':10}
        rows.append({'pass':True,'arm':arm,'case':case,'rep':rep,'stage':'done','author':usage,
                     'wake':[] if case in ('journal','watch') else [usage,usage],
                     'trace':{'profileOK':True,'files':[],'authorTools':{},'authorUsage':usage,'errors':{},'credentialShown':False}})
    return rows,metadata


class Paired(unittest.TestCase):
    def test_schedule_is_paired_and_holds_out_transfer_tasks(self):
        jobs=list(schedule(CASES,'AB',2))
        self.assertEqual(len(set(jobs)),24)
        self.assertFalse(set(CASES)&set(TRANSFER))
        for left,right in zip(jobs[::2],jobs[1::2]):
            self.assertEqual(left[1:],right[1:]);self.assertNotEqual(left[0],right[0])

    def test_wake_usage_is_marginal_and_script_has_no_wake(self):
        result=compare(*fixture())
        self.assertEqual(result['winner'],'B')
        self.assertEqual(result['arms']['A']['pairedTotal'],2800)
        self.assertEqual(result['arms']['B']['pairedWakes'],1440)

    def test_coverage_precedes_pass_count_and_token_cost(self):
        rows,metadata=fixture()
        for row in rows:
            if row['arm']=='B' and row['case']=='watch': row['pass']=False
            if row['arm']=='A' and row['rep']==1 and row['case'] in ('fixed','route','journal'): row['pass']=False
        result=compare(rows,metadata)
        self.assertEqual((result['winner'],result['criterion'],result['common']),('A','coverage',7))

    def test_missing_rows_duplicates_and_unverified_profile_block_decisions(self):
        rows,metadata=fixture()
        for corrupt in (rows[:-1],rows[:-1]+[rows[0]]):
            with self.assertRaises(ValueError): compare(corrupt,metadata)
        rows[1]['trace']['profileOK']=False
        with self.assertRaises(ValueError): compare(rows,metadata)

    def test_retained_pairs_are_complete_and_reproduce_frozen_inputs(self):
        texts={'A':'reference.zh.txt','B':'workflow.zh.txt','A+':'refined.zh.txt','A2':'checked.zh.txt'}
        for phase,cells,reps in [('paired',CASES,2),('transfer',TRANSFER,2),('regression',CASES,1),
                                ('routing',TRANSFER,2),('composition',('compose',),2)]:
            with self.subTest(phase=phase):
                rows,meta=load(HERE/(phase+'.jsonl'))
                self.assertEqual(meta['jobs'],[list(k) for k in schedule(cells,meta['candidates'],reps)])
                self.assertEqual(meta['candidates'],{k:sha(HERE/texts[k]) for k in meta['candidates']})
                self.assertEqual(meta['harness'],{k:sha(HERE/k) for k in meta['harness']})
                self.assertIn(compare(rows,meta)['winner'],meta['candidates'])
                for r in rows:
                    if 'author' in r: self.assertEqual(r['author'],r['trace']['authorUsage'])
                    if r['pass']:
                        self.assertFalse(r['trace']['credentialShown'])
                        self.assertEqual(len(r['wake']),sum(s=='submitted' for _,s in r['events']))
                        self.assertTrue(all(w['responses'] for w in r['wake']))

    def test_product_completes_coverage_on_the_same_build_and_template(self):
        rows,meta=load(HERE/'product.jsonl')
        self.assertEqual(meta['candidates'],{'A2':sha(HERE/'checked.zh.txt')})
        self.assertEqual({(r['arm'],r['case'],r['rep']) for r in rows},
                         {('A2',c,1) for c in CASES if c!='compose'})
        self.assertEqual(len(rows),5)
        self.assertTrue(all(r['trace']['profileOK'] for r in rows))
        for phase in ['routing','composition']:
            _,other=load(HERE/(phase+'.jsonl'))
            self.assertEqual(meta['binary'],other['binary'])
            self.assertEqual(meta['harness'],other['harness'])
            self.assertEqual(meta['candidates']['A2'],other['candidates']['A2'])

    def test_code_first_trials_keep_the_comparison_separate_from_development_checks(self):
        texts={'A2':'checked','P':'program','P2':'practical','S':'shipping','S2':'explicit'}
        initial=('fixed','route','threshold','compose','journal','watch')
        builds={}
        for phase,arms,cells in [('program',('A2','P'),initial),('practical',('P2',),initial),
                                ('shipping',('S',),('watch','threshold','route','compose')),
                                ('explicit',('S2',),('watch','threshold','route','large'))]:
            with self.subTest(phase=phase):
                rows,meta=load(HERE/(phase+'.jsonl'))
                builds[phase]=meta['binary']
                self.assertEqual(meta['profile'],PROFILE)
                self.assertEqual(meta['workers'],4)
                self.assertEqual(meta['harness'],{k:sha(HERE/k) for k in meta['harness']})
                self.assertEqual(meta['candidates'],{a:sha(HERE/(texts[a]+'.zh.txt')) for a in arms})
                self.assertEqual(meta['jobs'],[list(job) for job in schedule(cells,arms,1)])
                self.assertCountEqual(meta['jobs'],[[r['arm'],r['case'],r['rep']] for r in rows])
                for r in rows:
                    self.assertTrue(r['trace']['profileOK'])
                    self.assertIn('pipes',r['trace'])
                    if r['pass']:
                        self.assertFalse(r['trace']['credentialShown'])
                        self.assertEqual(len(r['wake']),sum(s=='submitted' for _,s in r['events']))
                        self.assertEqual(r['author'],r['trace']['authorUsage'])
                if len(arms)==2:
                    self.assertEqual(compare(rows,meta)['winner'],'A2')
                else:
                    with self.assertRaises(ValueError): compare(rows,meta)
        self.assertEqual(builds['program'],builds['practical'])
        self.assertEqual(builds['shipping'],builds['explicit'])

    def test_sensitive_values_are_not_trace_labels(self):
        p=Path('project/hook.json')
        for tool,argument,expected in [('read',{'path':'secret/connection.json'},'read:status'),
                ('write',{'path':str(p),'content':'secret'},'write:manifest-exact'),
                ('bash',{'command':'rg secret /outputs/secret.txt'},'bash:output')]:
            self.assertEqual(tool_tag({'name':tool,'arguments':argument},p),expected)


if __name__=='__main__': unittest.main()
