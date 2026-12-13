"""Offline tests of this round's registration, eligibility and sealed archive."""
from copy import deepcopy
import unittest

import results as r


class Study(unittest.TestCase):
    def test_only_one_insertion(self):
        self.assertEqual(r.study.fingerprint(r.study.guide("intent")),r.load(r.META)["variants"]["intent"])
        self.assertEqual(r.study.fingerprint(r.study.BASE),r.load(r.META)["variants"]["language"])
        self.assertEqual(set(r.ARMS),{"language","state","intent"})
        for arm, (anchor,extra) in r.study.CHANGES.items():
            text=r.study.guide(arm)
            self.assertEqual(text.count(extra),1)
            self.assertEqual(text.replace(anchor+extra,anchor),r.study.BASE)
        jobs,first=r.study.schedule()
        self.assertEqual(set(jobs),set(r.CASES))
        self.assertTrue(all(set(order)==set(r.ARMS) for order in jobs.values()))
        self.assertEqual(set(first["state"])^set(first["intent"]),set(r.OPEN))

    def test_retest_gate(self):
        def score(passed,win,loss):
            return dict(passed=passed,night=3,semantic={"overall":dict(language=loss,state=win)},
                        incidents={k:[] for k in ("unwanted","missing","excess-output","privacy")})
        b=score(20,0,0)
        self.assertFalse(r.recommend(b,score(20,2,2),"state"))
        self.assertTrue(r.recommend(b,score(20,2,1),"state"))
        self.assertTrue(r.recommend(b,score(21,1,1),"state"))
        self.assertFalse(r.recommend(b,score(21,0,1),"state"))
        for key in b["incidents"]:
            candidate=score(21,2,1)
            candidate["incidents"][key].append("venue")
            self.assertFalse(r.recommend(b,candidate,"state"))
        candidate=score(21,2,1)
        candidate["semantic"]["overall"]["unscored"]=1
        self.assertFalse(r.recommend(b,candidate,"state"))

    def test_archive(self):
        r.results(strict=True)
        rows=r.legacy.read_lines(r.ROWS)
        meta=r.load(r.META)
        with self.assertRaisesRegex(AssertionError,"missing or duplicate"):
            r.verify(rows[:-1],meta)
        tamper=deepcopy(rows)
        tamper[0]["trace"]["verified"]+=1
        with self.assertRaises(AssertionError):
            r.verify(tamper,meta)
        tamper=deepcopy(rows)
        next(t for t in tamper if t["pass"] and t["wake"])["wake"][0]["destination"]="other"
        with self.assertRaisesRegex(AssertionError,"receiver|wake"):
            r.verify(tamper,meta)


if __name__=="__main__":unittest.main()
