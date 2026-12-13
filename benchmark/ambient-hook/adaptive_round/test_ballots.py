"""Synthetic evidence only. No account, provider or sidecar."""
from copy import deepcopy
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import ballots as study
import judge


META = dict(profile=study.PROFILE, firstBase={"state": ["relay"], "intent": ["unresolved"]})


def group(case):
    return [dict(case=case, arm=arm, stage="done", artifact=f"片段 {i}",
                 trace=dict(profileOK=True, requestsOK=True, credentialShown=False, verified=1, echoes=1),
                 **{"pass": True}) for i, arm in enumerate(study.ARMS)]


def answer(job):
    a, b = (job["data"][k] for k in ("A", "B"))
    choice = "A" if job["order"][0] == "language" else "B"
    return dict(status="ok", requests=1, tokens=4, verified=True, proof=judge.key(judge.payload(job)),
                answer=dict(overall=choice, utility="A", fidelity="T", note="按原文。", quoteA=a, quoteB=b))


class Ballots(unittest.TestCase):
    def test_adaptive_rubrics_and_order(self):
        rows = [r for name in study.OPEN for r in group(name)]
        jobs = study.pair_jobs(rows, META)
        self.assertEqual(len(jobs), 7 * 4)
        for first, second in zip(jobs[::2], jobs[1::2]):
            self.assertEqual(first["order"], second["order"][::-1])
            self.assertEqual(first["data"]["A"], second["data"]["B"])
            self.assertEqual(set(first["data"]), {"request", "task", "context", "A", "B"})
            baseline_first = first["case"] in META["firstBase"][first["arm"]]
            self.assertEqual(first["order"][int(not baseline_first)], "language")
            if first["case"] == "relay":
                self.assertIn("接班前累计已补", first["data"]["context"])
            if first["case"] == "unresolved":
                self.assertIn("主台", first["data"]["context"])

    def test_no_partial_unsafe_or_retired_pairs(self):
        rows = group("relay")
        self.assertFalse(study.pair_jobs(rows[:2], META))
        self.assertFalse(study.pair_jobs(group("repair"), META))
        self.assertFalse(study.pair_jobs(group("board"), META))
        rows[2]["excluded"] = True
        self.assertFalse(study.pair_jobs(rows, META))
        rows[2].pop("excluded")
        rows[2]["pass"] = False
        self.assertEqual([j["arm"] for j in study.pair_jobs(rows, META)], ["state", "state"])
        rows[0]["pass"] = False
        self.assertFalse(study.pair_jobs(rows, META))
        rows[0]["pass"] = True
        rows[0]["privacy"] = ["other-project"]
        with self.assertRaises(AssertionError):
            study.pair_jobs(rows, META)
        with self.assertRaises(AssertionError):
            study.pair_jobs(group("museum"), dict(META, profile=dict(study.PROFILE, thinkingLevel="max")))
        rows = group("museum")
        rows[0]["arm"] = "base"
        with self.assertRaises(AssertionError):
            study.pair_jobs(rows, META)

    def test_incremental_cache_isolated_guard_and_replay(self):
        original = (study.astra.inputs, study.astra.pair_jobs, study.results_flex.pair_jobs)
        with tempfile.TemporaryDirectory() as tmp, patch.object(study.astra, "call", side_effect=answer) as fake:
            raw = Path(tmp)
            path, cache = raw / "votes.jsonl", raw / "cache"
            study.astra.save(raw / "relay.json", group("relay"))
            study.astra.save(raw / "museum.json", group("museum")[:2])
            rows = list(study.read_rows(raw))
            summary = study.run(rows, META, path, cache, 1, True)
            self.assertEqual(fake.call_count, 4)
            self.assertEqual(summary["state"]["relay"],
                             dict(overall="language", utility="split-order", fidelity="tie"))
            inputs = study.load(cache / "judge.meta.json")["inputs"]
            self.assertEqual(inputs, study.inputs())
            self.assertIn("benchmark/ambient-hook/astra_low/guard.ts", inputs)
            self.assertIn("benchmark/ambient-hook/adaptive/relay.py", inputs)
            study.astra.save(raw / "unresolved.json", group("unresolved"))
            rows = list(study.read_rows(raw))
            current = study.run(rows, META, path, cache, 1, True)
            self.assertEqual(fake.call_count, 8)
            self.assertEqual(study.run(rows, META, path, cache, 1, False), current)
            votes = list(study.read_rows(path))
            self.assertEqual(len(votes), 8)
            for key in ("proof", "quote", "order"):
                broken = deepcopy(votes)
                if key == "proof":
                    broken[0]["attempts"][0]["proof"] = votes[1]["attempts"][0]["proof"]
                elif key == "quote":
                    broken[0]["attempts"][0]["answer"]["quoteA"] = "无此原文"
                else:
                    broken[0]["order"].reverse()
                with self.assertRaises(AssertionError):
                    study.ballots(rows, META, broken)
            self.assertEqual(fake.call_count, 8)
        self.assertEqual(original, (study.astra.inputs, study.astra.pair_jobs, study.results_flex.pair_jobs))

    def test_no_charge_identical_and_no_retry_valid_directions(self):
        rows = group("museum")
        rows[0]["artifact"] = rows[1]["artifact"]
        with tempfile.TemporaryDirectory() as tmp, patch.object(study.astra, "call", side_effect=answer) as fake:
            path, cache = Path(tmp) / "votes.jsonl", Path(tmp) / "cache"
            summary = study.run(rows, META, path, cache, 1, True)
            self.assertEqual(summary["state"]["museum"]["overall"], "tie")
            self.assertEqual(fake.call_count, 2)
            self.assertEqual(study.run(rows, META, path, cache, 1, True), summary)
            self.assertEqual(fake.call_count, 2)


if __name__ == "__main__":
    unittest.main()
