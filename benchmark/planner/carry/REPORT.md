# 为什么要在集成任务里写清最终行为

本轮在 [BASE_G](prompts/BASE_G.md) 上分别试了两种补充。[ALONE](prompts/ALONE.md) 提醒执行者只能看到自己的任务和工作区文件。[CARRY](prompts/CARRY.md) 要求集成和验收任务写明最终行为及冲突处理。两版都达到[预设条件](protocol.md)，本轮选了 CARRY。[现行基线](../baseline.md)沿用这一要求，改写了第 7 条。

| 六题，每题规划两次 | BASE_G | ALONE | CARRY |
| --- | ---: | ---: | ---: |
| 整图两次判读都通过 | 12/12 | 12/12 | 12/12 |
| 末端任务四项全部通过的票数 | 7/24 | 18/24 | 24/24 |
| 只读末端任务，答对且能引用依据 | 28/48 | 32/48 | 38/48 |

**后续出题可以用具体冲突区分两版。** 例如同一项目已有置顶会话，又新建会话，谁排在前面？[评分记录](score-lock.json)中 `pin-2` 只列出要核查的状态，`pin-3` 写明新会话必须排在所有置顶项之后。每版两轮共四票，BASE_G、ALONE 和 CARRY 分别得到 0、2、4 票。工作区文件也能传递要求，这项只测任务文本提供了什么。

规划和评分均使用 GPT-6.2 Astra High，只评计划，未执行节点。[六道原题](fixtures/goals.json) · [判据](fixtures/gates.json) · [行为问答](fixtures/checks.json) · [离线复算](../../README.md#compile-planner)
