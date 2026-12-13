"""Offline checks of the relay case. No app or provider required."""
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

import relay


class RelayTests(unittest.TestCase):
    def test_two_workflows_and_known_failure_modes(self):
        controls = relay.calibrate()
        self.assertEqual(controls["good"], 2)
        self.assertTrue({"use-shift", "goods-as-done", "double-slip", "stale", "last-only",
                         "shortage", "private", "truthy"}.issubset(controls["bad"]))

    def test_no_future_snapshot_or_project_writes_before_publish(self):
        with TemporaryDirectory() as tmp:
            repo = Path(tmp)
            task = relay.Relay("relay", repo, None)
            task.prepare()
            current = repo / "current.json"
            self.assertFalse(any(json.loads(current.read_bytes()).values()))
            self.assertFalse(any((repo / "out").iterdir()))
            (repo / relay.CARD).write_text("prewritten", encoding="utf8")
            with self.assertRaisesRegex(AssertionError, "^extra-file$"):
                task.drive(None)

    def test_fresh_events_only_and_matching_blind_materials(self):
        calls = []

        class Recorder(relay._Control):
            def post(self, event, expect):
                state = json.loads((self.repo / "current.json").read_bytes())
                calls.append((expect, event, state))
                super().post(event, expect)

        with TemporaryDirectory() as tmp:
            task = relay.Relay("relay", Path(tmp), None)
            task.prepare()
            text = task.drive(Recorder(task.repo, "ledger"))
        self.assertEqual([s for dest, _, s in calls if dest == "optional"], list(relay.SNAPSHOTS))
        self.assertEqual([dest for dest, _, _ in calls], ["skip", "optional", "skip"] * 2 + ["skip"])
        self.assertEqual(len({e["id"] for _, e, _ in calls}), 7)
        self.assertEqual(calls[1][1]["payload"]["ref"], calls[-1][1]["payload"]["ref"])
        self.assertEqual(text.count("[编号]"), 2)
        context = relay.rationale()["context"]
        for _, event, snapshot in calls:
            self.assertIn(json.dumps(snapshot, ensure_ascii=False), context)
            for field in ("ref", "private"):
                self.assertNotIn(event["payload"][field], text + context)

    def test_six_readings_are_independent_and_strict(self):
        for i, row in enumerate(relay.EXPECTED):
            data = dict(reversed(list(zip(relay.KEYS, row))))
            relay.check_readings(json.dumps(data, indent=2), i)
            for key in relay.KEYS:
                with self.assertRaises(AssertionError):
                    relay.check_readings(json.dumps(data | {key: data[key]+1}), i)
        for text, expected in [
            (json.dumps(data | {"额外": 1}), "relay-fields"),
            (json.dumps(data | {"缺口": False}), "relay-integer"),
            ('{"缺口":1,' + json.dumps(data)[1:], "relay-duplicate-key"),
            (json.dumps(data) + "{}", "relay-invalid-json"),
        ]:
            with self.assertRaisesRegex(AssertionError, f"^{expected}$"):
                relay.check_readings(text, 1)
        self.assertTrue(relay.contains_id("桌号R-7｜", "R-7"))
        self.assertFalse(relay.contains_id("R-70", "R-7"))


if __name__ == "__main__":
    unittest.main()
