"""Recount the two-order Planner comparison. Optional --graphs verifies the locked plans."""
import argparse
from collections import Counter, defaultdict
from fractions import Fraction
from hashlib import sha256
import json
from pathlib import Path


ARMS = ("ONLY_C", "CARRY")
AXES = ("overall", "goal", "tasks", "integration")
OUTCOMES = (*ARMS, "tie", "split-tie", "split-position")


def check(ok, label):
    if not ok:
        raise ValueError(label)


def preference(pair, axis):
    a, b = pair
    check(Counter(a["order"]) == Counter(ARMS) and a["order"] == b["order"][::-1], "swap")
    choices = [{"A": p["order"][0], "B": p["order"][1], "T": "tie"}[p["raw"][axis]]
               for p in pair]
    check(choices == [p["choices"][axis] for p in pair], "decoded sides")
    if choices[0] == choices[1]:
        return choices[0]
    return "split-tie" if "tie" in choices else "split-position"


def verify_graphs(file, data):
    blob = file.read_bytes()
    check(sha256(blob).hexdigest() == data["source"], "graph lock")
    entries = json.loads(blob)["entries"]
    seen = set()
    for item in data["items"]:
        for arm, ref in item["basis"].items():
            graph = entries[ref["tag"]]
            seen.add(ref["tag"])
            check(graph["id"] == item["id"] and graph["round"] == 1 and graph["valid"], ref["tag"])
            encoded = json.dumps(graph["graph"], separators=(",", ":"), ensure_ascii=False)
            check(sha256(encoded.encode()).hexdigest() == ref["graph"], ref["tag"])
            check(sum(len(n["task"]) for n in graph["graph"]["nodes"]) == ref["chars"], "length")
            bits = [v["bits"] for task in graph["tasks"] for v in task]
            check(ref["taskVotes"] == [bits.count("1111"), len(bits)], "task votes")
            check(ref["strict"] == all(v["bits"].startswith("111111") for v in graph["whole"]), "strict")
            qa = [f for p in graph["bridge"]["end"] for f in p["findings"]]
            check(ref["answerVotes"] == [sum(f["status"] == "supported" for f in qa), len(qa)], "QA")
            if arm not in ARMS:
                continue
            tasks = {n["id"]: " ".join(n["task"].split()) for n in graph["graph"]["nodes"]}
            for p in item["passes"]:
                side = "AB"[p["order"].index(arm)]
                evidence = p["raw"][side]
                quote = " ".join(evidence["quote"].split())
                text = tasks.get(evidence["id"])
                status = ("unknown-id" if text is None else "absent" if not quote
                          else "matched" if quote in text else "unmatched")
                check(p["quotes"][side] == status, "evidence")
    check(seen == set(entries), "incomplete graph set")


def recount(data):
    items = data["items"]
    check(len({x["id"] for x in items}) == len(items) == 20, "item set")
    check(len({p["job"] for x in items for p in x["passes"]}) == 40, "two ballots per item")
    check(all(set(x["basis"]) == {"CORE", "BASE_G", *ARMS} for x in items), "screen")
    finalists = {arm for arm in items[0]["basis"] if all(x["basis"][arm]["strict"] for x in items)}
    check(finalists == set(ARMS), "finalists")
    strata = defaultdict(Counter)
    results = {axis: Counter() for axis in AXES}
    on_ties, on_differences = Counter(), Counter()
    longer = Counter()
    reversed_items = []
    for item in items:
        pair = item["passes"]
        strata[item["group"], item["lang"]][pair[0]["order"][0]] += 1
        for axis in AXES:
            outcome = preference(pair, axis)
            check(item["winner"][axis] == outcome, item["id"])
            results[axis][outcome] += 1
        a, b = [Fraction(*item["basis"][arm]["taskVotes"]) for arm in ARMS]
        prior = "tie" if a == b else ARMS[int(b > a)]
        check(item["old"]["task"] == prior, "absolute task comparison")
        winner = item["winner"]["overall"]
        if winner in ARMS:
            lengths = {a: item["basis"][a]["chars"] for a in ARMS}
            other = next(a for a in ARMS if a != winner)
            longer[lengths[winner] > lengths[other]] += 1
        if prior == "tie":
            on_ties[winner] += 1
        elif winner in ARMS:
            on_differences["agree" if prior == winner else "reverse"] += 1
            if prior != winner:
                reversed_items.append(item["id"])
        else:
            on_differences[winner] += 1
    check(all(counts == Counter(ARMS) for counts in strata.values()), "initial position balance")
    print("outcome", *OUTCOMES, sep="\t")
    for label, counts in {**results, "old ties": on_ties}.items():
        print(label, *(counts[k] for k in OUTCOMES), sep="\t")
    print("old non-ties", sum(on_differences.values()), dict(on_differences))
    print("stable reversals", reversed_items)
    print("winner had longer tasks", longer[True], "/", sum(longer.values()))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--graphs", type=Path, help="Original Neon score-lock.json")
    args = parser.parse_args()
    data = json.loads(Path(__file__).with_name("neon-pairs.json").read_text(encoding="utf-8"))
    if args.graphs:
        verify_graphs(args.graphs, data)
    recount(data)
