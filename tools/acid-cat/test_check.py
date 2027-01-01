import unittest

from check import check


class AcidCatGate(unittest.TestCase):
    def setUp(self):
        self.rows = [
            {
                "id": f"AC{i}",
                "kind": "layout",
                "name": "width",
                "expected": 40,
                "actual": 40,
                "pass": True,
            }
            for i in range(1, 661)
        ]
        self.rows.extend(
            {"id": f"S{i}", "kind": "syntax", "pass": False} for i in range(1, 138)
        )
        self.report = {
            "version": "1.1",
            "viewport": [1280, 800],
            "devicePixelRatio": 1,
            "results": self.rows,
            "passed": 660,
            "total": 660,
            "score": 1000,
        }

    def test_syntax_probes_are_informational(self):
        self.assertTrue(check(self.report)[0])

    def test_single_failure_in_either_cohort(self):
        for index in (0, 659):
            with self.subTest(index=index):
                row = self.rows[index]
                row.update({"pass": False, "actual": 41})
                self.report.update(passed=659, score=998)
                ok, summary = check(self.report)
                self.assertFalse(ok)
                for value in (row["id"], "40", "41", "659/660"):
                    self.assertIn(value, summary)
                row.update({"pass": True, "actual": 40})

    def test_runtime_error_despite_perfect_score(self):
        self.rows[0]["error"] = True
        self.assertFalse(check(self.report)[0])

    def test_mismatched_totals(self):
        self.report["total"] = 661
        self.assertFalse(check(self.report)[0])

    def test_incomplete_or_duplicate_results(self):
        self.rows[1] = self.rows[0]
        with self.assertRaises(ValueError):
            check(self.report)
        self.rows[1] = {**self.rows[0], "id": "AC2"}
        self.rows.pop(659)
        with self.assertRaises(ValueError):
            check(self.report)

    def test_wrong_environment(self):
        for key, value in [
            ("version", "1.0"),
            ("viewport", [800, 600]),
            ("devicePixelRatio", 2),
        ]:
            with self.subTest(key=key), self.assertRaises(ValueError):
                check({**self.report, key: value})


if __name__ == "__main__":
    unittest.main()
