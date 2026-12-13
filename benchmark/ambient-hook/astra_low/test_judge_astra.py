"""Local replay only. Every stand-in ballot is synthetic and stays in a temporary folder."""
from copy import deepcopy
import json
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import judge_astra as mod

META = dict(profile=mod.PROFILE, firstBase={"roles": ["museum"], "language": ["absent"]})


def group(case="museum"):
    return [dict(case=case, arm=arm, stage="done", artifact=f"片段 {n}",
                 trace=dict(credentialShown=False, profileOK=True, requestsOK=True, verified=2, echoes=2),
                 **{"pass": True}) for n, arm in enumerate(mod.ARMS)]


def response(job, *, invalid=False, level="low"):
    identity = mod.judge.payload(job)
    fields = dict(overall="A", utility="B", fidelity="T", note="依据原文。",
                  quoteA=job["data"]["A"], quoteB="伪造引文" if invalid else job["data"]["B"])
    msg = dict(provider="openai", model="gpt-6.3-astra", thinkingLevel=level, role="assistant", stopReason="stop",
               responseId=identity, usage=dict(totalTokens=20), content=[dict(type="text", text=json.dumps(fields))])
    process = SimpleNamespace(returncode=0, stdout=json.dumps(dict(type="message_end", message=msg)) + "\n")
    evidence = [{"start": True}, {"request": True}, {"response": mod.judge.key(identity)}]
    return mod.result(job, process, evidence)


class Judge(unittest.TestCase):
    def test_complete_objective_pairs_only(self):
        rows = group()
        self.assertFalse(mod.pair_jobs(rows[:2], META))
        self.assertFalse(mod.pair_jobs(group("board"), META))
        rows[2]["pass"] = False
        jobs = mod.pair_jobs(rows, META)
        self.assertEqual(len(jobs), 2)
        self.assertEqual(jobs[0]["order"], ["base", "roles"])
        self.assertEqual(jobs[0]["data"]["A"], jobs[1]["data"]["B"])
        self.assertEqual(jobs[0]["data"]["B"], jobs[1]["data"]["A"])
        self.assertEqual(set(jobs[0]["data"]), {"request", "context", "task", "A", "B"})
        rows[0]["trace"]["credentialShown"] = True
        with self.assertRaises(AssertionError):
            mod.pair_jobs(rows, META)
        self.assertEqual(len(mod.judge.ARMS), 5)

    def test_effort_quotes_and_profile(self):
        job = mod.pair_jobs(group(), META)[0]
        self.assertEqual(response(job)["status"], "ok")
        self.assertEqual(response(job, invalid=True)["status"], "format")
        with self.assertRaises(AssertionError):
            response(job, level="medium")
        with self.assertRaises(AssertionError):
            mod.pair_jobs(group(), dict(META, profile=dict(mod.PROFILE, thinkingLevel="medium")))

    def test_staged_inputs_cache_and_swap(self):
        with TemporaryDirectory() as folder:
            raw = Path(folder)
            path, cache = raw / "votes.jsonl", raw / "cache"
            mod.save(raw / "museum.json", group())
            rows = list(mod.read_rows(raw))
            with patch.object(mod, "call", side_effect=response) as fake:
                scores = mod.run(rows, META, path, cache, 2, True)
                self.assertEqual(fake.call_count, 4)
                self.assertEqual(scores["roles"]["museum"]["overall"], "split-order")
                self.assertEqual(scores["language"]["museum"]["fidelity"], "tie")
                self.assertEqual(scores, mod.run(rows, META, path, cache, 1, False))
                more = group("absent")
                for r in more:
                    r["artifact"] = "相同输出"
                result = mod.run(rows + more, META, path, cache, 2, True)
                self.assertEqual(fake.call_count, 4)
                self.assertEqual(result["roles"]["absent"]["overall"], "tie")
                votes = list(mod.read_rows(path))
                self.assertEqual(len(votes), 8)
                broken = deepcopy(votes)
                with_vote = [v for v in broken if v["attempts"]]
                with_vote[1]["attempts"][0]["proof"] = with_vote[0]["attempts"][0]["proof"]
                with self.assertRaises(AssertionError):
                    mod.ballots(rows + more, META, broken)
                rows[0]["artifact"] = "不同输出"
                with self.assertRaises(AssertionError):
                    mod.run(rows + more, META, path, cache, 1, True)
                self.assertEqual(fake.call_count, 4)

    def test_bad_attempts_remain_unscored(self):
        rows = group()
        with TemporaryDirectory() as folder, patch.object(mod, "call", return_value=dict(
                status="transport", requests=1, tokens=0)) as fake:
            votes = [mod.score(j, Path(folder)) for j in mod.pair_jobs(rows, META)]
            self.assertEqual(fake.call_count, 4 * mod.LIMIT)
            summary = mod.ballots(rows, META, votes)
            self.assertEqual(summary["language"]["museum"]["overall"], "unscored")


if __name__ == "__main__":
    unittest.main()
