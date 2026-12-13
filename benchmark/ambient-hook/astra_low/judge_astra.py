"""Astra Low, two independent presentations per matched, objectively passed open task.

Run --live once per batch of completed cases. Without --live this only validates
the archived votes. A partial batch never generates a ballot for an unfinished case.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor, as_completed
import json
import os
from pathlib import Path
import random
import subprocess
from tempfile import TemporaryDirectory
from unittest.mock import patch

from astra_profile import HERE, BENCH, ROOT, PROFILE, require
import judge
import results_flex
from challenges import OPEN
from sample import digest, load, save

FLEX = BENCH / "flex"
ARMS = ("base", "roles", "language")
CACHE = ROOT / ".tmp/ambient-astra/ballots"
META, ROWS, VOTES = (HERE / p for p in ("meta.json", "rows.jsonl", "votes.jsonl"))
LIMIT = 6


def inputs():
    paths = (HERE / "judge_astra.py", HERE / "guard.ts", HERE / "astra_profile.py",
             FLEX / "judge.txt", FLEX / "judge.py", FLEX / "results_flex.py", FLEX / "challenges.py")
    return {p.relative_to(ROOT).as_posix(): digest(p) for p in paths}


def complete(rows, meta):
    require(meta["profile"] == PROFILE and PROFILE == {"model": "openai/gpt-6.3-astra", "thinkingLevel": "low"},
            "wrong judge profile")
    require(set(meta["firstBase"]) == set(ARMS[1:]), "wrong ballot schedule")
    for case in OPEN:
        group = [r for r in rows if r["case"] == case and not r.get("excluded")]
        arms = {r["arm"] for r in group}
        require(len(group) == len(arms) and arms <= set(ARMS), "duplicate or unknown arm")
        if len(group) != len(ARMS):
            continue
        for row in group:
            if not row["pass"]:
                continue
            t = row["trace"]
            require(row.get("artifact") and row["stage"] == "done" and not results_flex.categorized(row)
                    and not row.get("auditErrors") and not t.get("auditErrors") and t["profileOK"]
                    and t["requestsOK"] and t["verified"] == t["echoes"] > 0, "unsafe or unverified ballot")
        yield from group


def pair_jobs(rows, meta):
    ready = list(complete(rows, meta))
    # The frozen helper expects five arms. Only change its arm list while enumerating.
    with patch.object(judge, "ARMS", ARMS):
        return list(results_flex.pair_jobs(ready, meta))


def ballots(rows, meta, votes):
    ready = list(complete(rows, meta))
    with patch.object(judge, "ARMS", ARMS), patch.object(results_flex, "ARMS", ARMS):
        return results_flex.ballots(ready, meta, votes)


def result(job, process, audit):
    require(audit and audit[0].get("start") and not any(r.get("rejected") for r in audit), "judge rejected")
    requests = sum(bool(r.get("request")) for r in audit)
    replies = [r["response"] for r in audit if "response" in r]
    events = [json.loads(line) for line in process.stdout.split("\n") if line.strip()]
    require(requests > 0 and not any(e.get("type", "").startswith("tool_execution") for e in events),
            "no request or tools used")
    messages = [e["message"] for e in events if e["type"] == "message_end" and e["message"]["role"] == "assistant"]
    if not replies and not any(m.get("responseId") or m.get("usage", {}).get("totalTokens") for m in messages):
        return dict(status="transport", requests=requests, tokens=0)
    require(process.returncode == 0 and len(replies) == 1 and requests >= len(messages) >= 1, "unverified reply")
    msg = messages[-1]
    require(judge.key(msg["responseId"]) == replies[0] and msg["provider"] == "openai"
            and msg["model"] == "gpt-6.3-astra" and msg["stopReason"] == "stop"
            and all(msg.get(k) in (None, "low") for k in ("providerThinkingLevel", "thinkingLevel"))
            and not any(p["type"] == "toolCall" for p in msg["content"]), "wrong judge reply")
    raw = "".join(p["text"] for p in msg["content"] if p["type"] == "text").strip()
    evidence = dict(requests=requests, tokens=msg["usage"]["totalTokens"], proof=replies[0], verified=True)
    try:
        answer = judge.validate(raw, job)
        require(len(answer["note"]) <= 140 and max(len(answer[k]) for k in ("quoteA", "quoteB")) <= 80, "length")
        return dict(evidence, status="ok", answer=answer)
    except (ValueError, AssertionError, KeyError, IndexError, TypeError):
        return dict(evidence, status="format")


def call(job):
    with TemporaryDirectory(prefix="astra-score-") as tmp:
        agent, work, audit = (Path(tmp) / p for p in ("agent", "work", "audit.jsonl"))
        agent.mkdir()
        work.mkdir()
        env = {k: v for k, v in os.environ.items() if not k.startswith(("PI_", "AMBIENT_BENCH_", "ASTRA_"))}
        env.update(PI_CODING_AGENT_DIR=str(agent), ASTRA_AUDIT=str(audit))
        with open(agent / "auth.json", "x", opener=lambda p, f: os.open(p, f, 0o600)) as out:
            json.dump({"openai": load(Path(os.environ["AMBIENT_BENCH_AUTH"]))["openai"]}, out)
        args = ["node", str(ROOT / "engine/entrypoint.mjs"), "--mode", "json", "--print",
                "--no-prompt-templates", "--no-themes", "--no-skills", "--no-extensions",
                "--no-mcp", "--no-approve", "--no-context-files", "--no-session", "--no-tools",
                "--extension", str(HERE / "guard.ts"), "--model", PROFILE["model"],
                "--thinking", PROFILE["thinkingLevel"], "--system-prompt", str(FLEX / "judge.txt")]
        proc = subprocess.run(args, cwd=work, env=env, input=judge.payload(job), capture_output=True,
                              encoding="utf8", timeout=300)
        with audit.open(encoding="utf8") as stream:
            return result(job, proc, [json.loads(line) for line in stream])


def label(job):
    return "-".join(str(job[k]) for k in ("case", "arm", "position"))


def score(job, folder):
    vote = {k: v for k, v in job.items() if k != "data"}
    vote.update(input=judge.key(judge.payload(job)), attempts=[])
    if job["data"]["A"] == job["data"]["B"]:
        return dict(vote, identical=True)
    for i in range(LIMIT):
        path = folder / f"{label(job)}.{i}.json"
        if not path.exists():
            save(path, dict(input=vote["input"], result=call(job)))
        record = load(path)
        require(record["input"] == vote["input"], "changed ballot")
        attempt = record["result"]
        vote["attempts"].append(attempt)
        if attempt["status"] == "ok":
            return vote
        require(attempt["status"] in ("format", "transport"), "cannot retry")
    return dict(vote, unscored=True)


def read_rows(path):
    if path.is_dir():
        # collect.py publishes case.json only once all three arms are locked.
        for case in OPEN:
            record = path / (case + ".json")
            if record.exists():
                rows = load(record)
                require(len(rows) == len(ARMS) and all(r["case"] == case for r in rows), "unlocked block")
                yield from rows
        return
    # A writer may be partway through its last line. Only a complete JSON
    # record can unlock a case. Never ignore malformed earlier records.
    with path.open("rb") as stream:
        for line in stream:
            try:
                yield json.loads(line)
            except (UnicodeError, ValueError):
                if line.endswith(b"\n"):
                    raise


def run(rows, meta, output, cache, workers, live):
    jobs = pair_jobs(rows, meta)
    known = results_flex.read_lines(output) if output.exists() else []
    saved = {label(v): v for v in known}
    recorded = {v["case"] for v in known}
    # Validate the archive before any model call. Never rejudge a valid direction.
    if known:
        ballots([r for r in rows if r["case"] in recorded], meta, known)
    if live:
        cache.mkdir(parents=True, exist_ok=True)
        lock = cache / "judge.meta.json"
        plan = dict(inputs=inputs(), firstBase=meta["firstBase"], profile=PROFILE, limit=LIMIT)
        if not lock.exists():
            save(lock, plan)
        require(load(lock) == plan, "changed judge inputs")
        pending = [j for j in jobs if label(j) not in saved]
        random.Random(9742).shuffle(pending)
        with ThreadPoolExecutor(workers) as pool:
            for position in (0, 1):
                tasks = [pool.submit(score, j, cache) for j in pending if j["position"] == position]
                for task in as_completed(tasks):
                    v = task.result()
                    saved[label(v)] = v
                    print(label(v), "attempts", len(v["attempts"]), flush=True)
        require(inputs() == plan["inputs"], "changed judge during run")
    require(set(saved) == set(map(label, jobs)), "ballots missing or extra")
    votes = [saved[label(job)] for job in jobs]
    summary = ballots(rows, meta, votes)
    if live and (not output.exists() or votes != known):
        tmp = output.with_suffix(".jsonl.new")
        with tmp.open("x", encoding="utf8", newline="\n") as stream:
            for vote in votes:
                stream.write(json.dumps(vote, ensure_ascii=False, separators=(",", ":")) + "\n")
        tmp.replace(output)
    return summary


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--live", action="store_true", help="Use paid Astra Low sessions for missing eligible votes")
    parser.add_argument("--rows", type=Path, default=ROWS, help="rows.jsonl or directory of locked case.json blocks")
    parser.add_argument("--meta", type=Path, default=META)
    parser.add_argument("--votes", type=Path, default=VOTES)
    parser.add_argument("--cache", type=Path, default=CACHE)
    parser.add_argument("--workers", type=int, default=2)
    args = parser.parse_args()
    summary = run(list(read_rows(args.rows)), load(args.meta), args.votes, args.cache, args.workers, args.live)
    print(json.dumps(summary, ensure_ascii=False))


if __name__ == "__main__":
    main()
