"""Offline evidence tests. No program is launched."""
import copy
import unittest
from cold_runs import summarize


def sample(i):
    name = f"run{i}"
    receipt = dict(schema=1, run_id=name, source="python_subprocess_popen",
                   candidate_sha256="a"*64, cold_start_qpc=str(i*1000), qpc_frequency="1000", pid=i)
    def event(n, label, elapsed, **extra):
        return dict(schema=1, run_id=name, sequence=str(n), event=label, qpc=str(i*1000+elapsed), **extra)
    identity = dict(attempt="1", window="2", model="3")
    page = dict(**identity, result="4", content="nonempty")
    return receipt, [
        event(1, "run_start", 1, frequency="1000", cold_start_qpc=str(i*1000)),
        event(2, "native_entry_ready", 20+i),
        event(3, "model_start", 40, **identity),
        event(4, "result_receipt", 50, **page),
        event(5, "react_commit_ack", 80+i, **page, input_focused=False),
        event(6, "main_interactive_ready", 80+i, **page, input_focused=False),
        event(7, "run_end", 200, complete=True),
    ]


class ColdEvidence(unittest.TestCase):
    def test_first_after_reboot_is_separate_and_small_series_is_incomplete(self):
        evidence = [sample(i) for i in range(1, 12)]
        short = summarize(evidence[:-1], {"run1"})
        self.assertFalse(short["enough_samples"])
        result = summarize(evidence, {"run1"})
        self.assertTrue(result["enough_samples"])
        self.assertEqual(result["count"], 10)
        self.assertEqual(result["native_ms"], {"median": 26.5, "max": 31})
        self.assertEqual(result["interactive_ms"], {"median": 86.5, "max": 91})
        self.assertEqual(result["after_reboot"][0]["interactive_ms"], 81)

    def test_commit_before_native_ready_is_possible(self):
        receipt, events = sample(1)
        native = events.pop(1)
        native["qpc"] = events[4]["qpc"] = "1095"
        events.insert(4, native)
        for i, event in enumerate(events, 1):
            event["sequence"] = str(i)
        self.assertEqual(summarize([(receipt, events)], set())["interactive_ms"]["median"], 95)

    def test_reject_unmatched_duplicate_invalid_and_incomplete_runs(self):
        cases = [(0, "frequency", "1"), (0, "cold_start_qpc", "1"), (1, "run_id", "other"),
                 (1, "event", "native_entry_degraded"), (2, "sequence", "5"),
                 (5, "result", "0"), (5, "qpc", "1000"), (5, "content", None),
                 (5, "attempt", "3"), (6, "complete", False), (4, "result", "9"),
                 (4, "input_focused", True), (4, "event", "invalid"), (3, "model", "6"),
                 (2, "event", "model_stop"), (6, "schema", True), (3, "qpc", "1001")]
        for index, key, value in cases:
            pair = sample(1)
            pair[1][index][key] = value
            with self.subTest(key=key), self.assertRaises(ValueError):
                summarize([pair], set())
        for key,value in [("candidate_sha256","b"*64),("run_id","run1"),("cold_start_qpc","1000")]:
            pairs = [sample(1),copy.deepcopy(sample(2))]
            pairs[1][0][key] = value
            with self.assertRaises(ValueError):
                summarize(pairs,set())
        with self.assertRaises(ValueError):
            summarize([sample(1),sample(1)],set())
        with self.assertRaises(ValueError):
            summarize([sample(1)],{"unknown"})


if __name__ == "__main__":
    unittest.main()
