"""Targeted offline controls. No provider, sidecar, or project access."""
from pathlib import Path
import sys
from tempfile import TemporaryDirectory
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "astra_low"))
import astra_profile  # Set up the frozen fixture imports.
from revisions import Revisions, _Local, calibrate


class RevisionControls(unittest.TestCase):
    def test_each_fault_rejected_at_its_intended_step(self):
        controls = calibrate()
        self.assertEqual(set(controls), {"amend", "rules"})
        for result in controls.values():
            self.assertEqual(result["good"], 2)
            self.assertEqual(len(set(result["bad"])), 5)

    def test_other_identifiers_and_machines(self):
        for name, steps in [("amend", 15), ("rules", 11)]:
            for mode in ("incremental", "rebuild"):
                with self.subTest(name=name, mode=mode), TemporaryDirectory() as tmp:
                    case = Revisions(name, Path(tmp), None)
                    case.random.seed(391)
                    case.prepare()
                    case.verify()
                    case.drive(_Local(case.repo, mode))
                    self.assertEqual(case.counter, steps)
                    case.verify()


if __name__ == "__main__":
    unittest.main()
