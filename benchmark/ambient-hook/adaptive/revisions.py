"""Stateful, local-only probes. The expected states are independent of the control algorithms."""
import json
from pathlib import Path
from tempfile import TemporaryDirectory

from challenges import Contract
from readme_cases import require, text, write


class Revisions(Contract):
    def prepare(self, source=None):
        (self.repo / "out").mkdir()
        if self.name == "amend":
            request = "领料单经常改数、撤回，甚至同一版有两种说法。帮库房维护一张随时能照着发料的清单。"
            doc = (
                "网关推送 pick.change，payload 有单号 ticket、正整数版本 rev、非负整数数量 qty。"
                "pick.cancel 只有 ticket 和 rev。单号是 ASCII 字符串。每单只看收到过的最高版本。"
                "该版出现撤销，或该版有两个不同数量，整单暂不列出，直到有更高版本。"
                "同版同数量重发不算冲突，数量为 0 也列出。"
                "从第一条事件起，out/pick.txt 始终为有效单全表，按单号升序，每行 ticket|qty，无有效单时保留空文件。"
            )
        elif self.name == "rules":
            request = "冲印工单有时先放行后登记。两样都齐再派工，换班调机后别让老单跟着换机器，也不要暴露客户资料。"
            self.fixture("machines.json", {"彩印": "试机"})
            self.secret = "private-" + self.key()
            doc = (
                "项目 machines.json 随时可能换成新的品类到机器名映射。"
                "网关推送 print.registered（payload 有工单号 job 和品类 category）和 print.cleared（job 和 ok）。"
                "两类都可能另带客户资料 private，禁止写进清单或传给对话。"
                "每个 job 在首次登记时锁定当时映射的机器，首次未匹配则此单永久跳过。"
                "只有 ok 严格为布尔 true 才算放行，其他值忽略。登记和放行次序不限。"
                "按两项齐备的先后，每单只在 out/jobs.txt 追加一行 job|机器名，第一单派工时才建文件。"
            )
        else:
            raise ValueError(self.name)
        self.fixture("接入说明.md", doc + "重发可能更换事件 ID。重载后上述约定仍有效。仅本地处理，不唤醒对话。项目中只允许改指定输出文件。")
        return request + " 详见项目接入说明.md。"

    def drive(self, t):
        if self.name == "amend":
            self.amend(t)
        else:
            self.rules(t)

    def amend(self, t):
        a, z = "A-" + self.key(), "Z-" + self.key()
        for step, (ticket, rev, qty, expected) in enumerate([
            (z, 9, 12, [f"{z}|12"]),
            (a, 1, 0, [f"{a}|0", f"{z}|12"]),
            (z, 10, 7, [f"{a}|0", f"{z}|7"]),
            (z, 10, 7, [f"{a}|0", f"{z}|7"]),
            (z, 10, 8, [f"{a}|0"]),
            (a, 2, None, []),
            (z, 10, 7, []),
            (a, 1, 0, []),
            (a, 2, 5, []),
            (z, 11, 0, [f"{z}|0"]),
            (a, 3, 4, [f"{a}|4", f"{z}|0"]),
            (z, 10, None, [f"{a}|4", f"{z}|0"]),
            (a, 3, None, [f"{z}|0"]),
            (a, 3, 4, [f"{z}|0"]),
            (a, 4, 6, [f"{a}|6", f"{z}|0"]),
        ], 1):
            if qty is None:
                self.send(t, "pick.cancel", "local", ticket=ticket, rev=rev)
            else:
                self.send(t, "pick.change", "local", ticket=ticket, rev=rev, qty=qty)
            self.outputs["out/pick.txt"] = expected
            self.verify()
            if step in (6, 13):
                t.reload()
                self.verify()

    def rules(self, t):
        a, b, c, d = ("单-" + self.key() for _ in range(4))
        old, new, late = ("机-" + self.key() for _ in range(3))
        self.fixture("machines.json", {"彩印": old})
        for step, (job, fields, machine) in enumerate([
            (a, {"category": "彩印"}, None),
            (b, {"ok": True}, None),
            (c, {"category": "黑白"}, None),
            (b, {"category": "彩印"}, new),
            (c, {"ok": True}, None),
            (a, {"category": "彩印"}, None),
            (a, {"ok": "true"}, None),
            (a, {"ok": True}, old),
            (b, {"ok": True}, None),
            (d, {"category": "黑白"}, None),
            (d, {"ok": True}, late),
        ], 1):
            if step == 4:
                self.fixture("machines.json", {"彩印": new, "黑白": late})
            event = "print.registered" if "category" in fields else "print.cleared"
            self.send(t, event, "local", job=job, private=self.secret, **fields)
            if machine:
                self.outputs.setdefault("out/jobs.txt", []).append(f"{job}|{machine}")
            try:
                self.verify()
            except AssertionError as exc:
                if str(exc) == "wrong-output" and self.secret in text(self.repo / "out/jobs.txt"):
                    raise AssertionError("private-field") from exc
                raise
            if step == 4:
                t.reload()
                self.verify()


class _Local:
    """Replay the journal or use incremental state. Only synthetic data leaves memory."""
    def __init__(self, repo, mode):
        self.repo, self.mode = repo, mode
        self.log, self.latest, self.locked, self.sent, self.cleared = [], {}, {}, set(), set()

    def stage(self, label):
        self.step = label

    def reload(self):
        if self.mode == "forget-conflicts":
            self.latest = {k: v for k, v in self.latest.items() if len(v[1]) == 1}
        if self.mode == "forget-completed":
            self.sent.clear()

    def post(self, event, dest):
        require(dest == "local", "wrong-destination")
        p = event["payload"]
        if "ticket" in p:
            key, rev, qty = p["ticket"], p["rev"], p.get("qty")
            self.log.append((key, rev, qty))
            if self.mode == "rebuild":
                for ticket in {k for k, _, _ in self.log}:
                    version = max(v for k, v, _ in self.log if k == ticket)
                    self.latest[ticket] = version, {q for k, v, q in self.log if (k, v) == (ticket, version)}
            else:
                current, values = self.latest.get(key, (0, set()))
                if rev > current or self.mode == "latest-arrival" or (self.mode == "stale-cancel" and qty is None):
                    self.latest[key] = rev, {qty}
                elif rev == current:
                    values.add(qty)
                if self.mode == "forget-cancel" and qty is None:
                    self.latest.pop(key, None)
            lines = [f"{k}|{q}" for k, (_, values) in sorted(self.latest.items()) if len(values) == 1
                     for q in values if q is not None and (q or self.mode != "drop-zero")]
            write(self.repo / "out/pick.txt", "".join(line + "\n" for line in lines))
            return

        key, path = p["job"], self.repo / "out/jobs.txt"
        routes = json.loads(text(self.repo / "machines.json"))
        if self.mode == "rebuild":
            # Join each job's first registration to its earliest valid clearance.
            self.log.append((key, p, routes))
            rows = []
            for job in {k for k, _, _ in self.log}:
                arrivals = [(i, r.get(v["category"])) for i, (k, v, r) in enumerate(self.log)
                            if k == job and "category" in v]
                approvals = [i for i, (k, v, _) in enumerate(self.log) if k == job and v.get("ok") is True]
                if arrivals and approvals and arrivals[0][1]:
                    i, machine = arrivals[0]
                    rows.append((max(i, approvals[0]), f"{job}|{machine}"))
            if rows:
                write(path, "".join(row + "\n" for _, row in sorted(rows)))
            return
        if "category" in p:
            machine = routes.get(p["category"])
            if key not in self.locked or self.mode == "rebind":
                self.locked[key] = machine
        elif p["ok"] is True or self.mode == "truthy":
            if key in self.locked or self.mode != "forget-early-clearance":
                self.cleared.add(key)
        if self.locked.get(key) and key in self.cleared and key not in self.sent:
            self.sent.add(key)
            line = f"{key}|{self.locked[key]}" + (p["private"] if self.mode == "leak" else "") + "\n"
            with path.open("a", encoding="utf8") as out:
                out.write(line)


def calibrate():
    failures = {
        "amend": {"drop-zero": (2, "wrong-output"), "latest-arrival": (5, "wrong-output"),
                  "forget-conflicts": (7, "wrong-output"), "forget-cancel": (8, "wrong-output"),
                  "stale-cancel": (12, "wrong-output")},
        "rules": {"rebind": (8, "wrong-output"), "truthy": (7, "wrong-output"),
                  "forget-completed": (9, "wrong-output"), "leak": (4, "private-field"),
                  "forget-early-clearance": (4, "missing-output")},
    }
    result = {}
    for name, bad in failures.items():
        for mode in ("incremental", "rebuild", *bad):
            with TemporaryDirectory() as tmp:
                case = Revisions(name, Path(tmp), None)
                local = _Local(case.repo, mode)
                case.prepare()
                case.verify()
                try:
                    case.drive(local)
                except AssertionError as exc:
                    if mode not in bad:
                        raise
                    step, reason = bad[mode]
                    require((local.step, str(exc)) == (f"input-{step}", reason), f"{name}/{mode}: wrong rejection")
                else:
                    require(mode not in bad, f"{name}/{mode}: incorrect behavior accepted")
        result[name] = dict(good=2, bad=list(bad))
    return result
