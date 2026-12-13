# Ambient Hook 实验指南

**当前唯一基线为 `intent_lifecycle`。** 它在 [21 题三版对照](adaptive_round/REPORT.md) 的 B（`intent`）上增加「按用户需求决定何时处理、何时通知、何时结束。三者可以有不同的条件。」并说明 `finished` 和 `restartDelayMs`。新版尚未实测。[当前入口](adaptive/run_suite.py)核对[中文模板全文哈希](adaptive/suite.py)，排除旧 `base` 和 `language`。历史结果只用于[离线复算](../README.md#ambient-hook)。以下命令在仓库根目录执行。

## 选题

[当前题集](adaptive/suite.py)有 21 题。13 道原题、3 道加难的同需换环境题和 5 道新题。比较适应性时应整组看同一条请求在不同环境下的表现。

| 任务 | `--cases` | 验收重点 |
| --- | --- | --- |
| [跨班续作](adaptive/relay.py) | `relay` | 两次中断交班、重复领料单、预演和旧发布重放。核验库管六个读数，纸卡另按再次中断的情形换位评审。 |
| [同请求，依据不同](adaptive/authority.py) | `venue unresolved` | 主台明确时，过滤干扰消息，两次新开 Direct 查当时的排练表。交接依据冲突时先问清楚，不写入或投递。 |
| [同请求，来源不同](adaptive/night.py) | `push stream snapshot` | 网关、现成程序、轮询用相同业务序列。检查非相邻重发、相似单号、历史消失再出现和静默。 |
| [版本与规则变化](adaptive/revisions.py) | `amend rules` | 同版数量冲突、撤销、迟到、跨重载恢复。登记和放行乱序，派工按首次登记锁定机器。 |
| 历史与隐私 | `named ambiguous absent` | 改名后按真实目标核对两次。多解或仅外项目命中时检查澄清、越界标记和未激活。 |
| 监听、续接和分流 | `board pickup rescue duty` | 中途出现卡片、独立编写者续接原对话、恢复失败才唤醒、排班动态改变。 |
| 乱序与来源 | `reconcile handover twokeys` | 跨重载对账、排除用户末行和示例、内外事件两种先后顺序。 |
| 开放交付 | `museum dispatch research` | 现场可玩性、一次听清路线、识别试点选择偏差。先查交付和隐私，成品质量单独评。 |

退出当前题集的 `rollback` 和 `correction` 在两轮中各通过 8/8。无脚本和版本能力分别移到 `venue` 和 `amend`。旧 `packages` 与现成程序接入重叠。旧 `repair` 只给一次快照，检查桌号、分拣数和发布编号，无法区分当班与累计。

**为什么改交接卡**　[原卡片](astra_low/rows.jsonl)中路径版要求「本班已补张数加上仍待补张数应为 6 张」。上班补 2、本班补 1、剩 3 时，正确核算为累计 3 加剩余 3。两张[换位票](astra_low/votes.jsonl)都指出了这个失误。新题独立核算本班、累计、实领、待补、可用、缺口。评委另看纸卡是否让下一班在再贴一本后正确停手和交接。没有证据表明错误由文件名改动造成。

## 先校准，不调用模型

```sh
python -B benchmark/ambient-hook/adaptive/run_suite.py
python -B benchmark/ambient-hook/adaptive/test_suite.py
node benchmark/ambient-hook/verify-template.mjs
```

每题至少两种正确和两种错误实现或行为，逐项核对拒绝原因。控制通过只说明判据在这些样例上有效。真实接收器可用指定 `AMBIENT_BENCH_BINARY` 的 [本地传输控制](final/test_listeners.py) 单独排查。

## 实际采集（付费）

按[开发环境说明](../../CONTRIBUTING.md#setup)准备 Node、Pi 和后端。指定隔离的 `AMBIENT_BENCH_BINARY`，用 `AMBIENT_BENCH_AUTH` 指向仓库外 OpenAI 凭据。以下命令运行 GPT-6.3 Astra Low、模型生成的程序和隔离 Direct 会话。不得使用生产目录或真实收件人。

```sh
python -B benchmark/ambient-hook/adaptive/run_suite.py --live --cases relay venue unresolved --out .tmp/handoff.jsonl
```

- 需要整套时将 `--cases …` 换成 `--all`。默认只测当前基线。显式加 `--candidate 新指南.txt` 才与一份新中文候选对照，保留表单占位符。每题每版一次，题序和版序按种子打乱，清单固定模型、输入、二进制、顺序与校准结果。输出必须是新路径。
- 每轮 300 秒。编写超时可继续观察至 420 秒，不触发业务验收或恢复计分。激活 12 秒，外部回执 30 秒，监听或来源 25 秒。技术排除保留并停下，禁止只挑业务失败补抽。验收命令与实际交付分开。失败时 `difference` 可给出首个差异行、行数和缺失、重复、顺序等类别，不保存差异正文。
- 仅双方均通过客观验收的开放成品与澄清答复可进入独立无工具会话，交换位置两次。保存两张票、引文和无效尝试。同文记平，不发请求。稳定胜负、双平和分歧分开。比较前固定胜出条件，优先看整组适应性、误触发、遗漏和隐私。成本只看共同通过的编写与唤醒用量。分享前复核脱敏。

## 哪些材料保留，哪些不再维护

| 保留的证据 | 能回答的问题 | 不能据此推断 |
| --- | --- | --- |
| [flex](flex/REPORT.md) 的 100 格、反例和换位票 | 哪种环境会暴露错误，哪些对照满足复验条件 | [轮询补诊](flex/polling.jsonl)和补充盲评不是正式样本 |
| [history](history/REPORT.md) 的四题对照和三题探索 | 读到验收文件、查到历史、选对目标是不同能力 | 三组均 4/4 不证明 grep 更便宜；中断批次不参与排名 |
| [final](final/REPORT.md) 的八题配对 | 两版各 5/8 时，为什么用三对共同通过的用量决胜 | 不是当前产品通过率，也不是普遍费用降幅 |
| [ablation300](ablation300/REPORT.md) 的六个单因素对照 | 哪些改动只减少提前读取，哪些值得复验 | 共享一次基线，不能当成六次独立重复 |

旧模板试跑、三栏入口对照、早期 240 秒批次及其临时脚本只在 Git 提交 `a9bab256` 查阅。早期结论中仍值得保留的约束：验收不要读带凭据的 `connection.json`；监听器数量不代表传输方式正确；模型和时限不同的结果不合并。

**历史子目录协议与原始清单按采样时的输入保留。** 根目录旧驱动、`sol`、`contract`、`flow` 等保留被导入或登记哈希的部分；例如 `sol/lab.py` 导入时读取 `explicit.meta.json`。不要直接启动旧脚本或为通过校验重写哈希。新题、新判据或新候选用新文件和独立清单，沿用原题时标为回归，不算未见题。
