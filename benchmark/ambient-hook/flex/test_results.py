"""Offline checks of pairing, isolation of the judge and the persisted archive."""
from copy import deepcopy
from pathlib import Path
import unittest

import results_flex as results
import judge
from sample import load, META, ARMS, digest
from trial import render
from challenges import CASES, OPEN


class Results(unittest.TestCase):
    def test_arm_isolation(self):
        d=dict(definitionPath="/test/hook.json",scriptsDirectory="/test/scripts",localData="/test/local",
               referenceDirectory="/test/ref",statusPath="/test/hook-status.json",checkCommand="pi-n --check-hook TEST",
               currentRunId="original",currentMode="direct")
        question='scripts/main.py 写完后运行以下命令检查配置，按错误提示修正并重查：@@CURRENT@@ $1'
        messages={a:render(d,a,question,True) for a in ARMS}
        self.assertEqual(len(set(messages.values())),5)
        self.assertEqual(len({m.split("\n\n---\n\n")[0] for m in messages.values()}),1)
        for m in messages.values():
            self.assertIn(question,m)
            self.assertEqual(m.count(d["checkCommand"]),1)
            self.assertIn('defaultTarget 应为 current',m)
        self.assertEqual(messages["tool"].replace("写完后检查配置，按错误提示修正并重查。可用以下命令：",
                                                   "写完后运行以下命令检查配置，按错误提示修正并重查："),
                         messages["base"])

    def test_ballot_orders(self):
        for a,b in (("base","interface"),("roles","base")):
            self.assertEqual(judge.choose("A",[a,b]),judge.choose("B",[b,a]))
        self.assertEqual(judge.verdict("tie","base"),"split-tie")
        self.assertEqual(judge.verdict("base","tool"),"split-order")
        self.assertEqual(judge.verdict("roles","roles"),"roles")
        meta=load(META)
        for case in OPEN:
            rows=[dict(case=case,arm=a,artifact="答案"+str(i),**{"pass":True}) for i,a in enumerate(ARMS)]
            jobs=list(judge.pairs(case,rows,meta))
            self.assertEqual(len(jobs),8)
            for first,second in zip(jobs[::2],jobs[1::2]):
                self.assertEqual(first["order"],second["order"][::-1])
                self.assertEqual(first["data"]["A"],second["data"]["B"])
                self.assertEqual(first["data"]["B"],second["data"]["A"])
                self.assertFalse({"arm","order","case","cost","trace"} & set(first["data"]))
            rows[1]["pass"]=False
            self.assertEqual(len(list(judge.pairs(case,rows,meta))),6)
            rows[0]["pass"]=False
            self.assertFalse(list(judge.pairs(case,rows,meta)))

    def test_reject_bad_quote(self):
        j=dict(data=dict(A="午班",B="夜班"))
        v=dict(overall="A",fidelity="T",utility="A",quoteA="午班",quoteB="夜班",note="正常")
        self.assertEqual(judge.validate(results.encode(v),j),v)
        with self.assertRaises(AssertionError):
            judge.validate(results.encode(v|dict(quoteB="上午")),j)

    def test_archive(self):
        report=results.report(strict=True)
        self.assertEqual(sum(s["n"] for s in report["scores"].values()),len(ARMS)*len(CASES))
        rows=results.read_lines(results.ROWS)
        meta=load(META)
        for subset in [rows[:-1],rows[:-1]+rows[:1]]:
            with self.assertRaisesRegex(AssertionError,"incomplete"):
                results.validate_rows(subset,meta,False)
        modified=deepcopy(rows)
        modified[0]["trace"]["verified"]+=1
        with self.assertRaises(AssertionError):results.validate_rows(modified,meta,False)
        passed=next(r for r in rows if r["pass"] and r["wake"])
        passed["wake"][0]["destination"]="unknown"
        with self.assertRaisesRegex(AssertionError,"receiver"):results.validate_rows(rows,meta,False)


if __name__=="__main__":unittest.main()
