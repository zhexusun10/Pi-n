# Pi^n 基准测试

以下命令均从仓库根目录执行。只想查看已有结果，直接用[离线复算](#离线复算)。

| 要做什么 | 入口 | 不调用模型的检查 |
| --- | --- | --- |
| 比较 Compile 默认 Planner 的任务说明与验收要求 | [CARRY 选版结果](planner/carry/REPORT.md) · [预注册方案](planner/carry/protocol.md) | [复算盲评并比对产品提示词](planner/carry/results.py) |
| 查看 Ambient Hook 最终采用的指南 | [最终选版：C-Example + Life](ambient-hook/final/REPORT.md) · [八题验收规则](ambient-hook/final/PROTOCOL.md) | `final/results_final.py` 离线复算 |
| 复查 Ambient Hook 的 C 消融（仅 Luna Max） | [新草稿生命周期，240 秒](ambient-hook/lifecycle/REPORT.md) · [六项逐个对照，300 秒](ambient-hook/ablation300/REPORT.md) | `lifecycle/results.py` 与 `ablation300/score.py` 离线复算 |
| 比较 Ambient Hook 的编写与投递效果 | [Luna 模板对照](ambient-hook/PROTOCOL.md) · [Sol 入口对照](ambient-hook/sol/PROTOCOL.md) · [Luna / Astra 接口版](ambient-hook/contract/REPORT.md) · [按事件流程组织的指南](ambient-hook/flow/REPORT.md) | 从已提交的 JSONL 复算 |
| 比较不同仓库指令对同一修复任务的影响 | [清理与重启实验协议](cleanup-ablation/protocol.md) | [probe.py](cleanup-ablation/probe.py) 校准历史版本 |
| 在 Harbor 任务环境中运行 Pi^n | [PiNAgent](harbor_agent.py) | [test_adapter.py](test_adapter.py) 检查适配器契约 |

**部分协议也是实验输入。** 采样清单分别包含 `ambient-hook/sol/PROTOCOL.md`、`ambient-hook/contract/PROTOCOL.md`、`ambient-hook/flow/PROTOCOL.md`、`ambient-hook/lifecycle/PROTOCOL.md`、`ambient-hook/ablation300/PROTOCOL.md`、`ambient-hook/final/PROTOCOL.md` 的哈希。清理实验从 `cleanup-ablation/protocol.md` 提取任务原文并登记哈希。更新使用说明时请保留这些原文。

## 离线复算

**Compile Planner**：从锁定的 36 张图、203 条任务和两遍盲评复算，不运行节点或调用模型。`--check-product` 另核对内置提示词与采样时的 CARRY 一致。历史复算可去掉该参数。请保留 `planner/carry/` 下已冻结的协议、评分标准、提示词和数据原文。

```sh
python -B benchmark/planner/carry/results.py --check-product
```

**Ambient Hook** 结果只需 Python 标准库即可复算，无需后端或账号。以下第一条复算最终选版，其余命令分别复算各自采样时的历史对照。终选只使用 OpenAI Luna Max；不要跨任务、模型或时限合并排名。

```sh
python -B benchmark/ambient-hook/final/results_final.py --check-inputs
python -B benchmark/ambient-hook/analyze.py benchmark/ambient-hook/paired.jsonl
python -B benchmark/ambient-hook/sol/results.py
python -B benchmark/ambient-hook/contract/results.py
python -B benchmark/ambient-hook/flow/results_flow.py
python -B benchmark/ambient-hook/lifecycle/results.py
python -B benchmark/ambient-hook/ablation300/score.py
```

## Cleanup ablation：仓库指令对照

实验从 Git 导出 `ded95974`，用 `7c1be94d` 的回归测试评分，不测当前工作树。需要这两个提交、macOS、`/usr/bin/sandbox-exec`、`/opt/homebrew/bin/git`、离线 Cargo 依赖、`rg` 和已配置 ZICC 的 Pi CLI。

**以下两步都会调用付费模型。** [run.py](cleanup-ablation/run.py) 先校准旧版和修复版（应为 20/80、80/80），再运行三组共九次任务。[grade.py](cleanup-ablation/grade.py) 在同一目录校验登记信息、运行隐藏测试并匿名评审，生成 `scorecard.json`。目录含原始会话和补丁，请留在仓库外。

```sh
out=$(mktemp -d "$HOME/pi-n-cleanup.XXXXXXXX") &&
  python3 -B benchmark/cleanup-ablation/run.py "$out" &&
  python3 -B benchmark/cleanup-ablation/grade.py "$out"
```

## Harbor：任务环境适配器

在独立的 Harbor 环境中导入 `benchmark.harbor_agent:PiNAgent`，指定 `--model provider/model`。仓库的[导入契约测试](test_harbor_agent.py)使用 Python 3.12 和 Harbor 0.23。[run.py](run.py) 由适配器上传到任务环境执行，不是本地批量测试入口。

- [Dockerfile](Dockerfile) 按远端可检出的完整 `PI_N_COMMIT` 构建基础镜像，不包含任务本身。任务镜像须保留自身依赖，Linux 宿主须允许 `bubblewrap` 使用用户命名空间。
- 适配器默认检查 `/installed-agent/pi-n` 的工作树、Pi 基线和发布二进制的提交标识。实跑会调用模型；通过 Harbor 传递凭据，不要把 `.env` 放进镜像。
- 在任务日志的 `result.json` 中查看执行路径和 `runMetrics.totalUsage`。`observedTraceUsage` 只统计已记录的回复，不能替代正式用量。`trace/` 可能含会话原文，分享前请脱敏。
