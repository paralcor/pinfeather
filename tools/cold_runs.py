"""Summarize explicit launch receipts and measurement files without starting the app."""
import argparse
import json
from pathlib import Path
import re
from statistics import median


def positive(value):
    if not isinstance(value, str) or not re.fullmatch(r"[1-9][0-9]{0,19}", value) or int(value) >= 2**64:
        raise ValueError("expected a positive u64 decimal string")
    return int(value)


def schema_one(record):
    return isinstance(record, dict) and type(record.get("schema")) is int and record["schema"] == 1


def measure(receipt, events):
    if (not schema_one(receipt) or receipt.get("source") != "python_subprocess_popen"
            or type(receipt.get("pid")) is not int or receipt["pid"] <= 0
            or not re.fullmatch(r"[A-Za-z0-9_-]{1,64}", str(receipt.get("run_id", "")))
            or not isinstance(receipt["run_id"], str)
            or not re.fullmatch(r"[a-f0-9]{64}", str(receipt.get("candidate_sha256", "")))
            or not isinstance(receipt["candidate_sha256"], str)):
        raise ValueError("invalid launch receipt")
    name = receipt["run_id"]
    origin = positive(receipt.get("cold_start_qpc"))
    hz = positive(receipt.get("qpc_frequency"))
    if not 7 <= len(events) <= 4096:
        raise ValueError("incomplete or oversized measurement")
    last = origin
    model = page = ack = native = interactive = None
    for sequence, event in enumerate(events, 1):
        if (not schema_one(event) or event.get("run_id") != name
                or event.get("sequence") != str(sequence)):
            raise ValueError("unmatched measurement or non-contiguous sequence")
        tick = positive(event.get("qpc"))
        label = event.get("event")
        # The hotkey event uses the OS dequeue tick, which can precede the
        # preceding write. Only the cold path is timed in this summary.
        if tick < origin or (label != "native_hotkey_dequeued" and tick < last):
            raise ValueError("inconsistent timestamps")
        last = max(tick, last)
        if sequence == 1:
            if (label != "run_start" or event.get("frequency") != str(hz)
                    or event.get("cold_start_qpc") != str(origin)):
                raise ValueError("launch clock mismatch")
        elif sequence == len(events):
            if label != "run_end" or event.get("complete") is not True:
                raise ValueError("measurement did not complete")
        elif label == "native_entry_ready" and native is None:
            native = tick
        elif label in ("run_start", "run_end", "native_entry_ready", "native_entry_degraded"):
            raise ValueError("duplicate or degraded launch")
        elif event.get("window") == "3" and positive(event.get("attempt")) >= 3:
            continue
        elif event.get("attempt") != "1" or event.get("window") != "2" or interactive is not None:
            raise ValueError("unexpected main window attempt")
        elif label in ("model_start", "model_stop"):
            model = positive(event.get("model")) if label == "model_start" else None
            page = ack = None
        elif label in ("result_receipt", "react_commit_ack", "main_interactive_ready"):
            if positive(event.get("model")) != model or event.get("content") not in ("empty", "nonempty"):
                raise ValueError("invalid first page")
            key = (positive(event.get("result")), event["content"])
            if label == "result_receipt":
                page, ack = key, None
            elif key != page or type(event.get("input_focused")) is not bool:
                raise ValueError("unmatched first page")
            elif label == "react_commit_ack":
                ack = event["input_focused"]
            elif ack is not event["input_focused"] or native is None or tick > origin + 30 * hz:
                raise ValueError("missing or stale interaction acknowledgement")
            else:
                interactive = tick
        else:
            raise ValueError("invalid cold run")
    if interactive is None:
        raise ValueError("missing main interaction")
    return {"run_id": name, "pid": receipt["pid"], "native_ms": (native-origin)*1000/hz,
            "interactive_ms": (interactive-origin)*1000/hz, "content": page[1]}


def summarize(pairs, after_reboot):
    seen = set()
    runs, first = [], []
    candidate = None
    for receipt, events in pairs:
        row = measure(receipt, events)
        if row["run_id"] in seen or candidate not in (None, receipt["candidate_sha256"]):
            raise ValueError("duplicate run id or mixed binaries")
        candidate = receipt["candidate_sha256"]
        seen.add(row["run_id"])
        (first if row["run_id"] in after_reboot else runs).append(row)
    if not seen or not after_reboot.issubset(seen):
        raise ValueError("missing runs or unknown reboot id")

    def stats(key):
        values = [row[key] for row in runs]
        return {"median": median(values), "max": max(values)} if values else None

    return {"candidate_sha256": candidate, "count": len(runs), "enough_samples": len(runs) >= 10,
            "native_ms": stats("native_ms"), "interactive_ms": stats("interactive_ms"),
            "runs": runs, "after_reboot": first}


def read_pair(receipt, log):
    rows = []
    with log.open(encoding="utf-8") as stream:
        for line in stream:
            if len(rows) >= 4096:
                raise ValueError("oversized measurement")
            rows.append(json.loads(line))
    return json.loads(receipt.read_text(encoding="utf-8")), rows


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--pair", nargs=2, type=Path, action="append", required=True, metavar=("RECEIPT", "LOG"))
    parser.add_argument("--after-reboot", action="append", default=[], metavar="RUN_ID")
    args = parser.parse_args()
    try:
        print(json.dumps(summarize((read_pair(*p) for p in args.pair), set(args.after_reboot)), indent=2))
    except (OSError, ValueError) as error:
        parser.error(str(error))
