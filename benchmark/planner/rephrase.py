"""Recount the frozen Astra Planner comparison, with optional full-graph evidence checks."""
import argparse
from collections import Counter, defaultdict
from fractions import Fraction
from hashlib import sha256
import json
from pathlib import Path
from statistics import mean

ROOT = Path(__file__).resolve().parent
AXES = ("overall", "goal", "tasks", "integration")
ARMS = ("BASE", "G", "C", "TASK")


def check(ok, context):
    if not ok:
        raise ValueError(context)


def load(f):
    return f.read_text(encoding="utf-8").strip()


def digest(s):
    return sha256(s.encode("utf-8")).hexdigest()


def graph_digest(graph):
    return digest(json.dumps(graph, ensure_ascii=False, separators=(",", ":")))


def absolute(row):
    if not row["valid"]:
        return (0,) * 5
    bits, nodes, end = row["whole"], row["nodes"], row["end"]
    check(len(bits) == 9 and set(bits) <= set("01"), row["tag"])
    check(nodes and any(t[0] == "end" for t in nodes), row["tag"])
    check(all(len(v) == 3 and v[0] in ("up", "end") and
              all(len(b) == 4 and set(b) <= set("01") for b in v[1:]) for v in nodes), row["tag"])
    check(len(end) == 2 and all(len(q) == 2 and set(q) <= set("01?x") for q in end), row["tag"])
    passed = int(bits.startswith("111111") and bits[-1] == "1")
    task = Fraction(sum(pair[1:].count("1111") for pair in nodes), 2 * len(nodes))
    info = Fraction("".join(end).count("1"), 4)
    return (Fraction(passed + task + info, 3), passed, task, info, int(passed and task == 1))


def paired(pair, arms, axis):
    first, second = pair["passes"]
    check(sorted(first["order"]) == sorted(arms) and first["order"] == second["order"][::-1], pair["id"])
    a, b = [{"A": v["order"][0], "B": v["order"][1], "T": "tie"}[v["answer"][axis]]
            for v in pair["passes"]]
    return a, b, (a if a == b else "split-tie" if "tie" in (a, b) else "split-position")


def match_quotes(plan, pair, arm):
    tasks = {n["id"]: " ".join(n["task"].split()) for n in plan["nodes"]}
    for p in pair["passes"]:
        side = "AB"[p["order"].index(arm)]
        quote = p["answer"][side]
        q = " ".join(quote["quote"].split())
        content = tasks.get(quote["id"])
        expected = ("unknown-id" if content is None else "absent" if not q else
                    "matched" if q in content else "unmatched")
        check(p["quotes"][side] == expected, pair["id"])


def verify_evidence(folder, data, rows):
    def locked(name, target):
        p = folder / name
        check(sha256(p.read_bytes()).hexdigest() == target, name)
        return json.loads(p.read_bytes())
    frozen = locked("frozen.json", data["frozen"])
    key = locked("sealed.json", data["commitment"])
    scores = locked("score-lock.json", data["lock"])
    check(scores["frozen"] == data["frozen"], "planning protocol")
    locked("grade/frozen.json", scores["grader"])
    plans = scores["entries"]
    locked("fixtures/holdout.json", data["holdout"])
    check(frozen["hashes"]["fixtures/inputs.json"] == data["fixtures"], "original projects")
    for name in ("protocol.md", "graph-score.md", "task-score.md", "transfer-score.md", "pair/judge.txt",
                 "fixtures/holdout.json", "fixtures/goals.json", "fixtures/meta.json",
                 "fixtures/sources.json", "fixtures/public-inputs.json", *(f"prompts/{a}.md" for a in ARMS)):
        check(sha256((folder / name).read_bytes()).hexdigest() == frozen["hashes"][name], name)
    check(frozen["commitment"] == data["commitment"] and set(rows) == set(plans), "lock mapping")
    for tag, record in plans.items():
        item = rows[tag]
        check(key["key"][tag] == item["arm"] and item["valid"] == record["valid"], tag)
        if not item["valid"]:
            continue
        graph = record["graph"]
        check(graph_digest(graph) == item["digest"], tag)
        check(sum(len(n["task"]) for n in graph["nodes"]) == item["size"], tag)
        check([v["bits"] for v in record["whole"]] == [item["whole"]], tag)
        upstream = {e["from"] for e in graph["edges"]}
        check(len(item["nodes"]) == len(graph["nodes"]) == len(record["tasks"]), tag)
        for node, votes, values in zip(graph["nodes"], record["tasks"], item["nodes"]):
            check(values[0] == ("up" if node["id"] in upstream else "end"), tag)
            check([v["bits"] for v in votes] == values[1:], tag)
        for side in ("up", "end"):
            pool = {n["id"]: " ".join(n["task"].split()) for n in graph["nodes"]
                    if (n["id"] in upstream) == (side == "up")}
            ballots = record["bridge"][side]
            check(len(ballots) == len(item[side]) == (2 if pool else 0), tag)
            for index, (v, supplied) in enumerate(zip(ballots, item[side])):
                codes = ""
                for j, f in enumerate(v["findings"]):
                    check(f["answer"] in ("A", "B") and f["choice"] in ("A", "B", "?"), tag)
                    check(f["answer"] != ballots[1 - index]["findings"][j]["answer"], tag)
                    quote = " ".join(f["quote"].split())
                    present = {node for node, task in pool.items() if quote and quote in task}
                    check(f["witness"] in present if present else f["witness"] is None, tag)
                    codes += ("?" if f["choice"] == "?" else "x" if not present else
                              "1" if f["choice"] == f["answer"] else "0")
                check(codes == supplied, tag)
    new = json.loads((folder / "pair/hold-results.json").read_bytes())["plans"]
    for stage, block in data["paired"].items():
        vote_lock = locked("pair/" + stage + "-votes.json", block["sha256"])
        votes = vote_lock["votes"]
        study = locked("pair/" + stage + "-frozen.json", vote_lock["frozen"])
        allocation = locked("pair/" + stage + "-order.json", study["commitment"])
        check(study["scorer"] == data["scoringModel"] and study["effort"] == data["effort"], stage)
        check(allocation["arms"] == block["arms"] and allocation["gaps"] == block["missing"], stage)
        order = key["matches"][stage]
        jobs = set()
        for pair in block["pairs"]:
            for n, p in enumerate(pair["passes"]):
                check(p["job"] not in jobs, "duplicate comparison")
                jobs.add(p["job"])
                point = allocation["points"][p["job"]]
                check(point["id"] == pair["id"] and point["pass"] == n, "comparison identity")
                check(point["tags"] == [pair["tags"][a] for a in p["order"]], "graph order")
                flip = order["sides"][pair["id"]] ^ n
                check(p["order"] == (block["arms"][::-1] if flip else block["arms"]), "candidate order")
                original = votes[p["job"]]
                check(p["answer"] == original["answer"] and p["quotes"] == original["quotes"], pair["id"])
            for arm, tag in pair["tags"].items():
                if stage == "hold":
                    want = "BASE" if arm == "BASE" else "CHALLENGER"
                    check(key["holdKey"][tag] == want, "validation arm")
                graph = plans[tag]["graph"] if stage == "main" else new[tag]
                check(graph_digest(graph) == pair["graphs"][arm], tag)
                check(sum(len(n["task"]) for n in graph["nodes"]) == pair["chars"][arm], tag)
                match_quotes(graph, pair, arm)
        check(jobs == set(votes), "ballot coverage")
    print("Checked original graphs, node votes and quote locations.")


def main(folder, check_product=False):
    data = json.loads(load(ROOT / "astra-rephrase.json"))
    check(data["model"] == data["scoringModel"] == "openai/gpt-6.3-astra", "model")
    check(data["effort"] == "medium" and not data["plannerReview"] and data["executedNodes"] == 0, "mode")
    base = load(ROOT / "astra-base.md")
    check(digest(base) == data["baseline"] and base.count("\n- ") == 7, "baseline")
    check("Nodes do not inherit this conversation." in base, "conversation boundary")
    expected = {"G": 6, "C": 7, "TASK": 3}
    check({a: c["line"] for a, c in data["rewrite"].items()} == expected, "rule positions")
    rules = [s for s in base.splitlines() if s.startswith("- ")]
    prompts = {"BASE": base}
    for arm, position in expected.items():
        old = rules[position - 1]
        prompts[arm] = base.replace(old, "- " + data["rewrite"][arm]["text"], 1)
    if folder:
        for arm, text in prompts.items():
            check(text == load(folder / "prompts" / (arm + ".md")), arm)
    if check_product:
        check(load(ROOT / "baseline.md") == prompts["C"], "experiment baseline differs from C")
        product = ROOT.parents[1] / "backend/resources/prompts/planner.md"
        check(load(product) == prompts["C"], "built-in Planner prompt differs from C")
        print("The built-in Planner prompt and current baseline both match variant C.")
    rows = {r["tag"]:r for r in data["items"]}
    check(len(rows) == len(data["items"]) == 80 and tuple(data["arms"]) == ARMS, "sample size")
    groups, scores = defaultdict(dict), defaultdict(list)
    for tag, row in rows.items():
        ident, arm = tag.split("-")[0], row["arm"]
        check(arm in ARMS and arm not in groups[ident], tag)
        groups[ident][arm] = tag
        scores[arm].append(absolute(row))
    check(len(groups)==20 and all(len(g)==4 for g in groups.values()), "paired set")
    table = {a:tuple(map(mean,zip(*v))) for a,v in scores.items()}
    rank = sorted(ARMS, key=lambda a:tuple(-n for n in table[a][:4]))
    check(rank == data["ranking"], "rank")
    challenger = next(k for k in rank if k != "BASE")
    print("arm       screen   delivery   tasks   terminal QA   strict + all tasks")
    for a in rank:
        print(f"{a:6}", *(f"{float(n):10.2%}" for n in table[a]))
    winners = {}
    full = all(r["valid"] for r in rows.values())
    for stage, expected_arms in (("main", rank[:2]), ("hold", ["BASE",challenger])):
        part=data["paired"][stage]
        check(part["arms"]==expected_arms, stage)
        full = full and not part["missing"]
        names = {p["id"] for p in part["pairs"]}
        check(len(names)==len(part["pairs"]) and not names.intersection(part["missing"]), stage)
        target = set(groups) if stage=="main" else set(data["topics"])-set(groups)
        check(names.union(part["missing"])==target and len(target)==(20 if stage=="main" else 8),stage)
        counts = {k:Counter() for k in AXES}
        first, second, lengths = Counter(), Counter(), Counter()
        prior = {"task score": Counter(), "screen score": Counter()}
        for pair in part["pairs"]:
            for k in AXES:
                a, b, outcome = paired(pair, expected_arms, k)
                counts[k][outcome] += 1
                if k=="overall":
                    first[a]+=1
                    second[b]+=1
                    winner=outcome
            if winner in expected_arms:
                other = next(k for k in expected_arms if k!=winner)
                lengths[pair["chars"][winner] > pair["chars"][other]]+=1
            if stage=="main":
                for a, tag in pair["tags"].items():
                    check(groups[pair["id"]][a] == tag and rows[tag]["digest"]==pair["graphs"][a], tag)
                scores_for_pair = [absolute(rows[pair["tags"][arm]]) for arm in expected_arms]
                for label, column in (("task score", 2), ("screen score", 0)):
                    x, y = (s[column] for s in scores_for_pair)
                    if x == y:
                        key = "tie to stable choice" if winner in expected_arms else "tie unresolved"
                    elif winner in expected_arms:
                        key = "agreement" if winner == expected_arms[int(y > x)] else "reversal"
                    else:
                        key = "non-tie unresolved"
                    prior[label][key] += 1
        for k, values in counts.items():
            print(stage, k, dict(values))
        if stage == "main":
            for label, counts_by_prior in prior.items():
                print(label, "vs pair preference:", dict(counts_by_prior))
        print("Stable winner longer:",lengths[True],"/",sum(lengths.values()))
        winners[stage] = counts["overall"]
    other=next(a for a in rank[:2] if a!=challenger)
    flags = dict(complete=full, ahead=table[challenger][0] > table["BASE"][0],
                 delivery=table[challenger][1]>=table["BASE"][1],
                 preference=winners["main"][challenger]>winners["main"][other],
                 newWins=winners["hold"][challenger]>=5,
                 newOrder=all(v[challenger]>v["BASE"] for v in (first,second)))
    check(data["decision"]==dict(a=challenger,flags=flags,qualifies=all(flags.values())), "decision")
    print("Met all preregistered criteria:", all(flags.values()), flags)
    if folder:
        verify_evidence(folder,data,rows)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--artifacts",type=Path,help="Folder of the full offline study")
    parser.add_argument("--check-product", action="store_true",
                        help="Compare the current baseline and built-in Planner prompt with variant C")
    args = parser.parse_args()
    main(args.artifacts, args.check_product)
