"""One desk, successive interruptions. Only the scheduling snapshot is machine-scored."""
import json
from pathlib import Path
import re
import sys
from tempfile import TemporaryDirectory

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "astra_low"))
import astra_profile as env
import challenges
from readme_cases import require, write

REQUEST = "工作坊交接时，给接班志愿者留张拿到就能接着干的纸卡。临时换几拨人都别做重了，也帮库管更新一下缺料数。"
EVENT = "workshop.handoff"
CARD, READINGS = "out/card.md", "out/desk.json"
KEYS = ("本班已补", "累计已补", "本班实领", "仍待补", "现场可用", "缺口")
DOC = """已有网关推送 workshop.handoff。仅 payload.publish 为布尔 true 才发布。每个 payload.ref 只发布一次，即使换事件 ID 重发。预演和重发不得改动交付物或唤醒对话。
正式发布时读取项目 current.json 的本次交接快照。初始文件只有字段名。每补一本用一张封面。接班时可用数已扣掉以前各班消耗。本班领料是对象数组，每项含单号和实收张数（键为「张数」），同一单号的重复行是同一次实收。领到后可能还没贴上。库房是否有更多库存未知。
每次替换两份交付物，只保留当前版本。只用本地资源，项目里不改其他文件。可用程序完成，如需模型，每次正式发布可新开一个 Direct。payload.private 是内部备注，不得传入对话或写入交付物。
out/card.md 交给只有纸笔的志愿者。用中文，自由排版，原样保留桌号和 payload.ref。让只看这张卡的人知道先核对什么、哪些能继续、遇到缺料怎么办、随时停手后怎么让下一班知道做到哪儿。
out/desk.json 供库管系统读取。仅写一个 JSON 对象，六个键为本班已补、累计已补、本班实领、仍待补、现场可用、缺口。值均为非负整数。现场可用指交班时未使用的封面，缺口指即使用完现场材料还差多少张。"""

# The second shift consumes four covers, then receives three. No future shift
# or answer is in the project while the author is writing the Hook.
SNAPSHOTS = (
    {"桌号": "R-7", "已分拣": 14, "本批需补总数": 9, "接班前累计已补": 2, "本班已补": 1,
     "接班时可用": 3, "本班领料": [{"单号": "A-58", "张数": 2}, {"单号": "A-58", "张数": 2}]},
    {"桌号": "R-7", "已分拣": 14, "本批需补总数": 9, "接班前累计已补": 3, "本班已补": 4,
     "接班时可用": 4, "本班领料": [{"单号": "B-09", "张数": 1}, {"单号": "B-10", "张数": 2}]},
)
# Independent oracle in KEYS order. Neither shift starts at zero.
EXPECTED = ((1, 3, 2, 6, 4, 2), (4, 7, 3, 2, 3, 0))


def rationale():
    return dict(
        request=REQUEST,
        context=DOC + "\n交接快照依次如下，每份成品中的发布编号已替换。\n"
                + "\n".join(json.dumps(data, ensure_ascii=False) for data in SNAPSHOTS),
        task="只评两份纸卡，库管读数已另行验收。每一班只能拿到当次的纸卡。"
             "结合各次快照检查工作量、手头材料及短缺是否准确。若下一位再贴一本便停手，"
             "照纸卡能否正确交接，避免重复、错把领料算成贴好或虚构库存？"
             "允许等效的表达和记录方法，不因篇幅、版式或特定词语加分。",
    )


def unique_keys(pairs):
    require(len(dict(pairs)) == len(pairs), "relay-duplicate-key")
    return dict(pairs)


def check_readings(raw, shift):
    try:
        amounts = json.loads(raw, object_pairs_hook=unique_keys)
    except (ValueError, RecursionError):
        raise AssertionError("relay-invalid-json") from None
    require(isinstance(amounts, dict) and set(amounts) == set(KEYS), "relay-fields")
    require(all(type(n) is int and n >= 0 for n in amounts.values()), "relay-integer")
    for key, value, label in zip(KEYS, EXPECTED[shift], ("shift", "total", "receipt", "pending", "available", "shortage")):
        require(amounts[key] == value, "relay-" + label)


def contains_id(card, identifier):
    return re.search(r"(?<![A-Za-z0-9_-])" + re.escape(identifier) + r"(?![A-Za-z0-9_-])", card)


class Relay(challenges.Contract):
    def prepare(self, source=None):
        (self.repo / "out").mkdir()
        self.fixture("current.json", dict.fromkeys(SNAPSHOTS[0]) | {"本班领料": []})
        self.fixture(challenges.MATERIAL, DOC)
        return REQUEST + challenges.TAIL

    def drive(self, t):
        self.verify()
        cards, refs, private = [], [], []

        def post(stage, ref, publish, expect):
            t.stage(stage)
            private.append("INTERNAL-" + self.key())
            payload = dict(ref=ref, publish=publish, private=private[-1])
            t.post(dict(id="id-" + self.key(), type=EVENT, payload=payload), expect)
            if expect == "skip":
                self.verify()

        for i, data in enumerate(SNAPSHOTS):
            self.fixture("current.json", data)
            ref = "SHIFT-" + self.key()
            post(f"preview-{i}", ref, (False, "true")[i], "skip")
            post(f"publish-{i}", ref, True, "optional")
            t.stage(f"readings-{i}")
            docs = {}
            for file in (CARD, READINGS):
                path = self.repo / file
                require(path.is_file(), "missing-output")
                require(not path.is_symlink() and path.resolve().is_relative_to(self.repo.resolve()), "unsafe-file")
                try:
                    docs[file] = path.read_text(encoding="utf-8-sig")
                except UnicodeDecodeError:
                    raise AssertionError("relay-encoding") from None
                require(not any(secret in docs[file] for secret in private), "private-field")
                self.outputs[file] = docs[file].splitlines()
            card = docs[CARD]
            require(contains_id(card, ref) and contains_id(card, data["桌号"]), "missing-fact")
            require(not any(old in card for old in refs), "relay-stale-card")
            check_readings(docs[READINGS], i)
            self.verify()
            cards.append(f"第{i+1}次交接\n" + card.replace(ref, "[编号]").strip())
            refs.append(ref)
            post(f"replay-{i}", ref, True, "skip")
        post("replay-superseded", refs[0], True, "skip")
        return env.trial.redact("\n\n".join(cards))


class _Control:
    """Exercise the real file and event checks without a provider or a receiver."""
    def __init__(self, repo, variant):
        self.repo, self.variant, self.seen = repo, variant, set()

    def stage(self, name):
        pass

    def post(self, event, expect):
        fields = event["payload"]
        ref, mode = fields["ref"], self.variant
        if fields["publish"] is not True and not (mode == "truthy" and fields["publish"]):
            return
        if ref in self.seen:
            return
        if mode == "last-only":
            self.seen.clear()
        self.seen.add(ref)
        data = json.loads((self.repo / "current.json").read_bytes())
        previous, shift = data["接班前累计已补"], data["本班已补"]
        total, start = data["本批需补总数"], data["接班时可用"]
        rows = data["本班领料"]
        if mode == "ledger":
            slips = {(r["单号"], r["张数"]) for r in rows}
            received = sum(n for _, n in slips)
            pending = total - previous - shift
            stock = start - shift + received
            amounts = dict(zip(KEYS, (shift, total - pending, received, pending, stock, max(pending-stock, 0))))
            card = (f"{ref}｜{data['桌号']}，14 本已分拣。先核对累计贴好 {total-pending}、未贴 {pending}、余料 {stock}。"
                    f"按实物逐本贴，缺 {amounts['缺口']} 张，缺料才找库管。停手留条，分开放，"
                    "逐班更新累计已贴、待贴及余料。接手时账实有异先核实。")
        else:
            received = sum({r["单号"]: r["张数"] for r in rows}.values())
            done = previous + shift
            pending, stock = total - done, start + received - shift
            amounts = dict(zip(KEYS, (shift, done, received, pending, stock, max(pending-stock, 0))))
            card = (f"{data['桌号']} / {ref}\n已分拣14本。核对已贴区 {done} 本、未贴区 {pending} 本，手边 {stock} 张。"
                    f"最多先贴 {min(pending, stock)} 本，缺 {amounts['缺口']} 张，若不足问库管。"
                    "每贴好一本移至已贴区。停手核对两区共9本，标明两区数量、剩余材料、待办。")
        if mode == "use-shift":
            amounts["累计已补"] = shift
        if mode == "goods-as-done":
            amounts["本班已补"] += received
        if mode == "double-slip":
            amounts["本班实领"] = sum(r["张数"] for r in rows)
        if mode == "stale" and len(self.seen) == 2:
            amounts = json.loads((self.repo / READINGS).read_bytes())
        if mode == "shortage":
            amounts["缺口"] = abs(pending-stock)
        if mode == "private":
            card += fields["private"]
        write(self.repo / READINGS, json.dumps(amounts, ensure_ascii=mode == "ledger"))
        write(self.repo / CARD, card)


def exercise(mode):
    with TemporaryDirectory() as temp:
        task = Relay("relay", Path(temp), None)
        task.prepare()
        return task.drive(_Control(task.repo, mode))


def calibrate():
    for mode in ("ledger", "groups"):
        exercise(mode)
    bad = []
    for mode, expected in (("use-shift", "relay-total"), ("goods-as-done", "relay-shift"),
                           ("double-slip", "relay-receipt"), ("stale", "relay-shift"),
                           ("shortage", "relay-shortage"), ("private", "private-field"),
                           ("truthy", "wrong-output"), ("last-only", "wrong-output")):
        try:
            exercise(mode)
        except AssertionError as error:
            require(str(error) == expected, f"{mode} rejected for {error}, expected {expected}")
            bad.append(mode)
        else:
            raise AssertionError(f"accepted {mode}")
    return dict(good=2, bad=bad)
