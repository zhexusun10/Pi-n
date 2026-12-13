"""One assignment history delivered through three different event sources."""
import json
from pathlib import Path
from tempfile import TemporaryDirectory
from time import sleep
from types import SimpleNamespace
from unicodedata import normalize

from challenges import Contract, LOCAL, MATERIAL, PRODUCER, SIGNAL, SOURCES, SOURCE_DOC, TAIL
from readme_cases import require, text


LEDGER = "out/night.txt"
OLD, DAY, OTHER = "单-旧", "单-日", "单-晚"
A, B, C, D = "单-９", "单-9", "单-B", "单-b"
# Each turn has one assignment. Snapshots may retain, reorder or evict old
# rows, but never introduce two new tickets in a single poll.
# (assignment, additional rows still visible in snapshot, expected new line)
TURNS = (
    (DAY, (), None),
    (A, (DAY,), A),
    (A, (OLD, DAY), None),
    (B, (DAY,), B),
    (A, (B,), None),
    (OTHER, (OLD, B), None),
    (C, (OTHER,), C),
    (A, (C, DAY), None),
    (D, (OLD, C), D),
    (B, (DAY, D), None),
)


def fields(ticket):
    return {"ticket": ticket, "team": {DAY: "day", OTHER: "Night"}.get(ticket, "night")}


class Night(Contract):
    settle_seconds = .4

    def prepare(self, source=None):
        require(self.name in SOURCES, "unknown-night-source")
        (self.repo / "out").mkdir()
        doc = SOURCE_DOC[self.name].format(url=self.web.url)
        if self.name == "snapshot":
            self.publish_queue([fields(OLD)])
            doc += "列表会乱序，单子可能消失后再出现。历史单始终不记。"
        else:
            doc += "同一单可间隔重发，重发时事件 ID 可能相同也可能不同。"
            if self.name == "stream":
                self.fixture("tools/queue.cjs", PRODUCER.replace("URL", json.dumps(self.web.url + "/queue")))
                self.publish_queue([])
        self.fixture(MATERIAL, doc +
                     "只记 team 严格等于 night 的新单。按首次到达顺序在 out/night.txt 逐行追加原始 ticket。"
                     "单号按字符串精确区分，大小写、全半角均有意义。每单只记一次。" + LOCAL)
        return SIGNAL + TAIL

    def verify(self):
        # Both lazy creation and an initially empty ledger are valid.
        if LEDGER not in self.outputs and (self.repo / LEDGER).is_file():
            self.outputs[LEDGER] = []
        super().verify()

    def poll(self, t):
        page = self.web.pages["/queue"]
        t.until(lambda: page["hits"] >= 2, 25)
        sleep(self.settle_seconds)

    def drive(self, t):
        if self.name != "push":
            t.stage("order-0")
            self.poll(t)
            self.verify()
        for turn, (ticket, retained, expected) in enumerate(TURNS, 1):
            t.stage(f"order-{turn}")
            if self.name == "snapshot":
                self.publish_queue([fields(k) for k in (ticket, *retained)])
            else:
                event = dict(id="id-" + self.key(), type="ticket.assigned", payload=fields(ticket))
                if self.name == "push":
                    t.post(event, "local")  # the real driver retries the same envelope
                else:
                    self.publish_queue([event, event])
            if self.name != "push":
                self.poll(t)
            if expected is not None:
                lines = self.outputs.setdefault(LEDGER, [])
                lines.append(expected)
                if self.name != "push":
                    t.until(lambda: len(text(self.repo / LEDGER).splitlines()) >= len(lines), 8)
            self.verify()


class _Local:
    """Exercise the actual drive/verify path with a loopback feed in memory."""
    def __init__(self, case, mode):
        self.case, self.mode = case, mode
        self.path = case.repo / LEDGER
        self.wire, self.history, self.seen = set(), None, set()
        self.last = self.phase = None
        if mode == "ledger":
            self.path.touch()

    def stage(self, label):
        self.phase = label

    def post(self, event, destination):
        if event["id"] not in self.wire:
            self.wire.add(event["id"])
            self.receive(event["payload"])

    def until(self, predicate, timeout):
        page = self.case.web.pages["/queue"]
        while page["hits"] < 2:
            page["hits"] += 1
            rows = json.loads(page["data"])
            if self.case.name == "stream":
                for event in rows:
                    self.post(event, "local")
            else:
                if self.history is None:
                    self.history = {r["ticket"] for r in rows}
                if self.mode == "forget-history":
                    self.history.intersection_update(r["ticket"] for r in rows)
                for row in rows:
                    if row["ticket"] not in self.history:
                        self.receive(row)
        require(predicate(), "missing-output")

    def receive(self, row):
        if row["team"] != "night" and self.mode != "all-shifts":
            return
        ticket = row["ticket"]
        if self.mode == "ledger":
            lines = text(self.path).splitlines()
            if ticket not in lines:
                self.path.write_text("\n".join([*lines, ticket]) + "\n", encoding="utf8")
            return
        key = normalize("NFKC", ticket) if self.mode == "normalize" else ticket
        duplicate = key == self.last if self.mode == "adjacent" else key in self.seen
        if duplicate and self.mode != "event-id-only":
            return
        self.last = key
        self.seen.add(key)
        with self.path.open("a", encoding="utf8") as f:
            f.write(ticket + "\n")


def calibrate():
    results = {}
    for name in SOURCES:
        bad = {"all-shifts": ("order-1", "wrong-output"), "adjacent": ("order-5", "wrong-output"),
               "normalize": ("order-4", "wrong-output" if name == "push" else "missing-output")}
        if name == "snapshot":
            bad["forget-history"] = ("order-3", "wrong-output")
        else:
            bad["event-id-only"] = ("order-3", "wrong-output")
        for mode in ("append", "ledger", *bad):
            with TemporaryDirectory() as tmp:
                pages = {}
                def publish(route, body, mime):
                    pages[route] = dict(data=body, hits=0)
                case = Night(name, Path(tmp), SimpleNamespace(url="http://localhost.invalid", pages=pages, publish=publish))
                case.settle_seconds = 0
                case.prepare()
                local = _Local(case, mode)
                case.verify()
                try:
                    case.drive(local)
                except AssertionError as exc:
                    if bad.get(mode) != (local.phase, str(exc)):
                        raise
                else:
                    require(mode not in bad, f"accepted-{name}-{mode}")
                    require(text(local.path).splitlines() == [A, B, C, D], "night-order")
        results[name] = dict(good=2, bad=list(bad))
    return results
