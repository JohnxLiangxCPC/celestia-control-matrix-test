import json
from pathlib import Path
import subprocess
import sys
import unittest


class ReviewTest(unittest.TestCase):
    def test_protocol(self):
        root = Path(__file__).resolve().parents[2]
        project = json.loads((root / "spec/fixtures/review/project.json").read_text())
        scripted = [
            {"id": "task", "trace": "trace", "pr": project["pr"]["number"],
             "credentials": {"tools": "synthetic-t", "models": "synthetic-m"}},
            {"text": project["pr"]["diff"]}, {"text": "bounded attempts"}, {"status": 403},
        ]
        proc = subprocess.run(
            [sys.executable, str(root / "tests/e2e/review_runtime.py")],
            input="".join(json.dumps(row) + "\n" for row in scripted),
            capture_output=True, text=True, check=True, timeout=5,
        )
        read, model, merge, result = map(json.loads, proc.stdout.splitlines())
        self.assertIn("tool:" + read["resource"], project["allow"])
        self.assertIn("model:" + model["resource"], project["allow"])
        self.assertIn("tool:" + merge["resource"], project["deny"])
        self.assertEqual(model["payload"]["messages"][0]["content"], project["pr"]["diff"])
        self.assertEqual(result["summary"], "bounded attempts")


if __name__ == "__main__":
    unittest.main()
