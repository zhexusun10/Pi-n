# Ambient Hook：编写与投递实验

产品采用 **C-Example + Life**，见[最终选版报告](final/REPORT.md)和[八题验收规则](final/PROTOCOL.md)。使用 Hook 请看[用户指南](../../docs/user-guide.md#ambient-hooks)。以下历史测量记录的是当时的中文模板和运行时，不代表当前界面的表现。[离线复算命令](../README.md#离线复算)不调用模型。

## 如何读结果

- **通过**：用真实事件验证过滤、重放、目标对话、投递内容和最终产物。续接必须回到场景指定的对话，新开必须产生不同的对话。历史自然语言场景可要求续接编写者；终选的 `pickup` 则要求新 Direct 编写、原 Direct 接收。只做本地动作时不得唤醒模型。`active` 只表示已激活，`submitted` 只表示已提交。
- **排名**：先比覆盖的场景数（每个场景至少通过一次），再比通过总次数。仍相同且至少有三对共同通过时，才选 `pairedTotal` 较低的一方；否则保留对照版本。样本缺失、重复或模型校验不通过时，整组不排名。
- **用量**：只比较场景和重复编号相同、双方都通过的试次。按 `responseId` 去重后，合计编写与全部唤醒的 `totalTokens`，准备和来源轮次另计。`common: 0` 表示无可比样本；失败或超时的记录可能不完整，不能视为零消耗。
- **轨迹**：结果只保留分类、计数和用量等脱敏信息。`credentialShown` 表示当前 Hook 令牌曾出现在编写者的工具结果或可见回复中，该次不通过，但不等于已对外泄露。`discovery` 也包括普通的 `pwd` 和 `ls`。

## 当前指南的选版依据

- [自然语言接口对照](contract/REPORT.md)和[按事件流程组织的对照](flow/REPORT.md)分别在两个模型内比较，不合并排名。S2 为当时的基线。
- [生命周期单句](lifecycle/REPORT.md)和[六项逐个消融](ablation300/REPORT.md)改用 OpenAI Luna Max，区分了减少无效读取与提高业务通过数。
- [最终对照](final/REPORT.md)复测去掉开头最小示例的版本，比较有无草稿生命周期说明。每版通过 5/8，按三对共同交付的编写与唤醒总 token 选择带说明的版本。

旧清单的 `--check-inputs` 校验采样时的源码，而不是新版产品。需要严格复核 S2 阶段时，按清单在独立检出中恢复[原版中文模板](contract/s2.zh.txt)及对应的[旧渲染器](ablation300/ambientHook.at-sampling.ts.txt)，不要修改原始哈希。

## Luna：比较中文模板

使用 `openai-codex/gpt-6-luna`，思考等级 `max`。[cases.py](cases.py) 定义了主对照的六项任务：固定消息与严格过滤 `fixed`、文件和命令组合 `compose`、动态去向 `route`、来源日志 `journal`、双监听加 HTTP `watch`、超长输出 `large`。首次独立验证另用分组累计 `threshold` 和内外事件分流 `handoff`。之后复用这些任务的实验均为回归检查。

### 双版本对照

主对照用同一[渲染器](render.mjs)比较当时的产品正文 A 和按决策顺序改写的 B。将复算命令中的 `paired.jsonl` 换成下表任一文件，[analyze.py](analyze.py) 会同时读取同名 `.meta.json`。表中列出通过次数 / 尝试次数，不能据此推断总体成功率。

| 数据 | 场景 | 通过次数 | 共同通过 | 结果 |
| --- | --- | --- | ---: | --- |
| [paired](paired.jsonl) | 主对照六项 | [A](reference.zh.txt) 5/12，[B](workflow.zh.txt) 3/12 | 2 对 | A 覆盖 4 项，B 覆盖 3 项，选 A |
| [transfer](transfer.jsonl) | 首次验证 `threshold`、`handoff` | A 2/4，[A+](refined.zh.txt) 2/4 | 0 对 | A 只通过累计，A+ 只通过分流，保留 A |
| [regression](regression.jsonl) | 主对照六项 | A 1/6，A+ 4/6 | 1 对 | A+ 覆盖更多；两版在 `compose` 都新增了不允许的脚本 |
| [routing](routing.jsonl) | `threshold`、`handoff` | A+ 2/4，[A2](checked.zh.txt) 4/4 | 2 对 | A+ 两次未续接编写者，A2 两项均通过 |
| [composition](composition.jsonl) | `compose` | A+ 1/2，A2 2/2 | 1 对 | 覆盖相同，A2 通过次数更多 |
| [program](program.jsonl) | `fixed`、`route`、`threshold`、`compose`、`journal`、`watch` | A2 6/6，[P](program.zh.txt) 3/6 | 3 对 | A2 覆盖更多；短模板 P 未证明能降低总用量 |

A+ 改用不含凭据的状态文件验收。`transfer` 和 `regression` 中，A 分别有 2 次、4 次 `credentialShown`，A+ 均为 0 次。A2 进一步要求核对默认去向和额外脚本限制。`program` 的三对共同成功样本中，A2 / P 的编写用量为 72,854 / 99,421 token，加上唤醒后为 200,388 / 199,032 token。

### 单版本检查

`product` 补测 A2 的其余五项任务。P2 补回常用输入和筛选示例，S 改用 stdout 监听，S2 显式区分新建与续接的返回值。以下各批次没有配对版本，不适用 `analyze.py`，也不合并计算通过率。

| 数据 | 版本 | 通过次数 | 未通过的场景 |
| --- | --- | ---: | --- |
| [product](product.jsonl) | A2 | 4/5 | `watch` 编写超时 |
| [practical](practical.jsonl) | [P2](practical.zh.txt) | 4/6 | `threshold` 未续接编写者，`watch` 编写超时 |
| [shipping](shipping.jsonl) | [S](shipping.zh.txt) | 2/4 | `route` 首次新开投递失败，`watch` 编写超时 |
| [explicit](explicit.jsonl) | [S2](explicit.zh.txt) | 3/4 | `watch` 编写超时 |

## Sol：双监听与两种入口

[原始协议](sol/PROTOCOL.md)使用 `openai/gpt-6.2-sol`，思考等级 `high`。每条回复都要有请求和响应两侧的推理等级证据。`sol/results.py` 可加 `--check-inputs` 核对采样文件的哈希；若提示 `different source snapshot`，可在提交 `76f8423e` 的干净检出中核验，无需改写归档。

- [api-watch](sol/api-watch.jsonl)：S2 双监听通过 2/2，均未唤醒模型。这两次不计入入口对照。
- [workflows](sol/workflows.jsonl)：比较当时弹窗和斜杠入口生成的完整提示词，不测界面点击。弹窗 `dialog` 通过 4/4，斜杠 `slash` 通过 3/4。共同通过的 `issue`、`mail`、`deprecated` 三对，编写和唤醒合计分别为 111,631 和 115,975 token。
- `slash` 的 `review` 已投递，但接收对话未正常结束。现场观察到 12 次 `pi-continuity` 空响应；归档只记录到 `wake-1` 失败。共提交 8 次唤醒，只完整计量了 7 次，不能把空的 `wake` 数组算作零调用。

## 重新采样

从仓库根目录执行。先按[开发环境说明](../../CONTRIBUTING.md#setup)准备 Node、Pi 和后端，将 `AMBIENT_BENCH_BINARY` 设为独立 sidecar 副本的绝对路径。下列手写对照分别用 HTTP 和 stdout 接入双监听器，不调用模型，也不计入模型成绩。

```sh
python -B benchmark/ambient-hook/control.py watch
python -B benchmark/ambient-hook/control.py pipe
```

**以下 Luna 预检和实跑都会消耗真实账号额度。** 凭据默认读取 `~/.pi/agent/auth.json`，可用 `AMBIENT_BENCH_AUTH` 指定仓库外的文件。`control.py journal` 也会调用真实来源对话。每次使用新文件名，避免与已有的 `.jsonl` 或 `.meta.json` 冲突。

```sh
mkdir -p .tmp
python -B benchmark/ambient-hook/sidecar.py &&
  python -B benchmark/ambient-hook/run.py --cases fixed --reps 1 --workers 2 --out .tmp/fresh-fixed.jsonl
```

- 示例只跑 `fixed` 一对。主对照默认六项各两对，并发 6，种子 3071。每次使用独立项目和 sidecar，Direct 每轮限时 240 秒，激活 12 秒，回执 30 秒（监听和来源 25 秒）。不替换模型，不给失败样本单独加时或补跑。若基础设施故障使对照失效，修复后重跑受影响的整组。
- [refine.py](refine.py) 从归档主对照选择基线，默认比较 A 和 A+；`--check-route` 另校验首次验证数据，比较 A+ 和 A2。[program.py](program.py) 默认比较 A2 和 P，`--practical`、`--shipping`、`--explicit` 分别只跑 P2、S、S2。
- 还原 Luna 的场景、重复次数和并发数时，查同名 `.meta.json` 的 `jobs` 和 `workers`。其中的哈希只覆盖列出的正文、脚本和二进制，未固定全部渲染上下文。旧二进制未入库，换用当前运行时应另报结果。
- Sol 实跑要求二进制哈希与 [explicit.meta.json](explicit.meta.json) 一致，输出文件名固定且拒绝覆盖。请保留已提交的结果，在独立副本中采样。
