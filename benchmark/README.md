# Pi^n 基准测试

以下命令均从仓库根目录执行。只想查看已有结果，直接用[离线复算](#离线复算)。

| 要做什么 | 入口 | 不调用模型的检查 |
| --- | --- | --- |
| 复查 Ambient Hook 的 C 消融（仅 Luna Max） | [新草稿生命周期，240 秒](ambient-hook/lifecycle/REPORT.md) · [六项逐个对照，300 秒](ambient-hook/ablation300/REPORT.md) | `lifecycle/results.py` 与 `ablation300/score.py` 离线复算 |
| 比较 Ambient Hook 的编写与投递效果 | [Luna 模板对照](ambient-hook/PROTOCOL.md) · [Sol 入口对照](ambient-hook/sol/PROTOCOL.md) · [Luna / Astra 接口版](ambient-hook/contract/REPORT.md) · [按事件流程组织的指南](ambient-hook/flow/REPORT.md) | 从已提交的 JSONL 复算 |
| 比较不同仓库指令对同一修复任务的影响 | [清理与重启实验协议](cleanup-ablation/protocol.md) | [probe.py](cleanup-ablation/probe.py) 校准历史版本 |
| 在 Harbor 任务环境中运行 Pi^n | [PiNAgent](harbor_agent.py) | [test_adapter.py](test_adapter.py) 检查适配器契约 |

**部分协议也是实验输入。** 采样清单分别包含 `ambient-hook/sol/PROTOCOL.md`、`ambient-hook/contract/PROTOCOL.md`、`ambient-hook/flow/PROTOCOL.md`、`ambient-hook/lifecycle/PROTOCOL.md`、`ambient-hook/ablation300/PROTOCOL.md` 的哈希。清理实验从 `cleanup-ablation/protocol.md` 提取任务原文并登记哈希。更新使用说明时请保留这些原文。

## 离线复算

Ambient Hook 结果只需 Python 标准库即可复算，无需后端或账号。下列命令依次复算 Luna 主对照、Sol 双监听及入口对照、OpenAI Luna 和 Astra 的两次历史自然语言指南对照（S2 对接口版、S2 对事件流程版），以及仅使用 Luna Max 的生命周期单句消融与六项逐个对照。

```sh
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
