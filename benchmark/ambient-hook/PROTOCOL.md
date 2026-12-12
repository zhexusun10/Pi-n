# 七字段 Hook：编写与投递对照（事前约定）

从仓库根目录仅复算现有数据（不调用模型）：`python -B benchmark/ambient-hook/analyze.py benchmark/ambient-hook/paired.jsonl`。文件名也可换为 `transfer.jsonl`、`regression.jsonl` 或 `routing.jsonl`。同名 `.meta.json` 记录各自的快照哈希和排程。没有共同成功的配对时，配对合计为 0，表示**缺少可比样本**，不是零消耗。

重新实跑会使用真实账号、产生 token 消耗。先将 `AMBIENT_BENCH_BINARY` 指向要测的独立 sidecar 副本，用 `python -B benchmark/ambient-hook/sidecar.py` 预检，凭据默认取自本机 Pi；不把凭据放在工作树。进入此目录后按需执行下列命令，始终使用新输出文件。`refine.py` 依据本次保留的主对照数据选择基线；`--check-route` 还校验已保留的首轮修订。旧二进制不入库，复测当前运行时不要冒充原二进制的结果。

```sh
python -B run.py --out fresh-main.jsonl
python -B refine.py --cases threshold handoff --reps 2 --out fresh-transfer.jsonl
python -B refine.py --reps 1 --out fresh-regression.jsonl
python -B refine.py --check-route --cases threshold handoff --reps 2 --out fresh-routing.jsonl
```

单独校验纯程序场景可用 `control.py watch`（不调用模型）或 `control.py journal`（只调用真实来源对话）。不计入任一候选。原始会话、工具参数和输出均不写入结果文件；工具标签为固定类别，`discovery` 包含普通的 `pwd`/`ls`，不能全部理解成无效搜索。`credentialShown` 表示检测到当前 Hook 的实际令牌出现在编写者工具结果或可见回复，不代表发生了外部泄露。该项会使试次不通过，若同时违反其他约束则保留先观察到的错误。`extra-script` 检查专用目录中是否多出脚本文件，不排斥内联程序。

比较两份中文正文：[A，实验开始时的产品版](reference.zh.txt) 与 [B，按决策顺序组织](workflow.zh.txt)。两者都走 `src/services/ambientHook.ts` 的真实模板渲染，保留草稿生成的绝对路径、绑定 ID、可用的日志和模型目录引用，移除本地命令行。除正文外不改变系统提示、工具和用户需求。首次执行前将当前 debug sidecar 复制到工作树外的隔离运行路径或忽略的 `.tmp/` 内，设 `AMBIENT_BENCH_BINARY` 为其绝对路径；启动时记录哈希和排程。

- 每次独立 sidecar、临时项目、应用数据和只含目标 provider 的配置。编写、来源和唤醒都只准 `openai-codex/gpt-6-luna` / `max`。配置和角色环境固定，校验每条 assistant 的 provider、model、thinkingLevel、providerThinkingLevel，不满足即停、不回退。以真实 Pi session 的 `responseId` 去重计算 provider usage。准备轮次与来源轮次分账，不计入编写及唤醒。脚本专用必须不产生额外对话或唤醒。
- 6 个工作流 × 2 个候选 × 2 次独立编写。种子 3071，按重复轮次打散场景、同场景打散候选，相邻入队；并发 6。每轮 Direct 最多等待 240 秒，编写后另等 12 秒激活，回执最多 30 秒（监听和来源 25 秒）。允许作者自己修正，不提供人为提示或修复。初次草稿来自首页或已创建的真实 Direct，续接必须就是编写的那个 Run。新开目标每次都必须不同。
- `fixed`：首页，严格类型与多字段过滤，固定消息逐字投递，新开两次。`compose`：已有对话，变动文件和带空格的命令路径，输入只执行一次、重复引用、插值字面量，续接两次。`route`：阈值、通配、拒绝类型不符、私有字段隔离，一次新开一次续接。`journal`：外部开关 + 真实来源轮次，重新加载、日志区分用户与最终回答，纯脚本。`watch`：跨项目、两路独立托管监听和一路 HTTP，拒绝与重放，纯脚本。`large`：首页，明确模型与思考等级，超长命令输出，真实新 agent 两次从全文查找预览外的值。具体请求、随机值生成、程序调用计数与验收见 `cases.py`。除需求明确限制外，不要求采用某种具体代码、筛选位置或字段组合。
- 通过要求端到端成功，包括真实动作、实际投递文本或必需值、作用目标、拒绝分支、重试和最终产物；不能把 active 当作完成。记录脱敏工具次序、错误、首次激活、定义形状、分阶段 token、凭据误显示和路径偏差，既看失败也看成功。发现模型、计分器或基础设施异常时保留记录；若基础设施令对照无效，先修正并对称重跑受影响整组，禁止单独补成功样本。
- 先比较覆盖的工作流数（每类至少一次成功），再比全部通过数。同分时在同一场景与重复编号都成功的配对上比较编写加全部唤醒的 `totalTokens`，至少三对才用成本决胜，否则保留 A。工具路径、修正次数和探索成本是解释证据，不因程序写法不同扣分；小样本不估计普遍成功率。失败消耗另列下界。
- 第一阶段结束后才可按轨迹修改胜出正文或运行时。独立验证用 `threshold`（持久化分组累计与三次续接）及 `handoff`（真实内部事件仅本地动作、外部事件新开两次）。另选首轮暴露问题的工作流回归，明确标记非盲测。比较改动前后，保留首轮数据，不将开发反馈、验证数据或预检并入主排名。改动无证据支持时不强推。

## 主对照结束后、复验开始前锁定

主对照按覆盖面选中 A。A+ 是针对已观测行为的修订，不重新参与主排名：保留七字段，单独给出程序和文件输入写法，提示日志记录形状、ID 去重与监听程序复用，用新增的无凭据状态文件验收。A 和 A+ 都在同一份新二进制上运行，不用新旧二进制间的差额推断单因素因果。

1. `transfer.jsonl`：`threshold`、`handoff` 各两个配对，共 8 次独立编写。
2. `regression.jsonl`：主对照六类各一个配对，共 12 次独立编写，观察回归和成本，不计入独立验证。保持原 240 秒和最多 6 路并发，不对少数超时单独加时。
3. 两组分开列出覆盖、成功、共同成功格耗费及状态文件泄露次数。复验覆盖和成功不得倒退，重点检查新流程有无凭据进入作者工具结果。未达到要求则说明待解决项，不将开发格宣传成泛化能力。

## 续接诊断（独立验证结束后追加）

`transfer.jsonl` 中 A+ 两次完成混合投递，但两次累计任务都在实测第一次续接时开了新对话，定义均无顶层 target。A 在两个任务上的结果恰好相反。因此不能凭总分持平就直接采用 A+。追加 A+ 与 A2 的定向回归，两者都使用带 `defaultTarget` 的同一新二进制。A2 把去向核对移至保存前，明确目标与草稿绑定的区别，并提示检查状态回执的默认去向。`routing.jsonl` 只重测 `threshold` 和 `handoff`，各 2 个配对，限时、并发上限、验收同前。此时两类任务都是已见任务，结果单列 `routing.jsonl`，不重新定义独立验证。两类均要通过且不得再次错投，才采用这次修订；否则保留有证据的安全改动并指出局限。

启动 A2 前另一个明确的约束问题已在 `regression.jsonl` 重现：A 和 A+ 的 compose 都能交付两次正确消息，却在 Hook 专用目录新建了用户不允许的脚本。因此 A2 同时澄清禁用额外脚本的范围。单独用 `--check-route --cases compose --reps 2 --out composition.jsonl` 作 2 个配对的已见场景复查。这是整版对照，不能把效果归因于一个句子。

## 定稿覆盖检查

在去向与组合复查结束后，A2 已在两组中各自通过，`verify-template.mjs` 核对中文产品渲染与 A2 逐字相同。只再补测定稿此前没运行的五类工作流，各一次：`python -B refine.py --check-route --arms A2 --cases fixed route journal watch large --reps 1 --workers 5 --out product.jsonl`。不再更改正文或重复补跑失败。此文件为单臂覆盖检查，不用 `analyze.py` 做双臂排名。定稿在不同工作流上的重复数不同，不能把 11 次运行合并成泛化通过率。
