# Sol High · Ambient Hook（启动前约定）

准备、编写、新建和续接都只用 `openai/gpt-6.2-sol`，`high`，不允许替代模型。`AMBIENT_BENCH_BINARY` 指向与 `../explicit.meta.json` 哈希相同的 sidecar 副本。每次独立项目与临时 Pi 目录，凭据不进入工作树。预检、手写对照不计分。不与 Luna 或其他 provider 合并统计。运行以下实测命令会产生真实模型费用，不能覆盖已有数据。

Pi 的 OpenAI Responses 路径在不发 configuration_update 时可省略 providerThinkingLevel，不能把缺失当作验证通过。`effort.js` 在临时 Pi 目录监听请求和响应，按响应 ID 摘要关联。逐条要求请求 effort 与响应中返回的 effort 都为 high，且会话 provider/model/thinkingLevel 正确，若有 providerThinkingLevel 也必须正确。监听器不改请求、提示词和工具，不记录 headers、正文或原始 ID。

1. `python -B benchmark/ambient-hook/sol/api_watch.py`：原 S2 中文正文和 `cases.py` 的 `watch`，原请求与 240 秒时限，两份独立程序并发编写。跨项目托管双监听器与 HTTP 联用，核对每路落盘、过滤、重放和零模型唤醒。不限定传输。`api-watch.jsonl` 不进入下组排名。
2. `python -B benchmark/ambient-hook/sol/readme.py --live workflows`：`workflows.jsonl` 中四个 README 工作流，各做一对。对比现有斜杠模板（slash，需求在末尾）与新建弹窗模板（dialog，需求在前）。相同三项需求通过真实产品渲染器生成，比较的是入口产生的完整文本，不是单独测语序或点击流程。随机业务值、隔离项目和端口每次新建。种子 3071 打乱场景和两臂入队顺序，每次仅一对并发。每个 Direct 240 秒，激活 12 秒，回执 30 秒，监听 25 秒。发现额度、鉴权、模型或冻结文件异常，停止下一对，不排名。不延长超时或挑选结果补跑。

- `review`：本地只读 CLI 替代 gh，每秒轮询以缩短时间。首批不报，旧邀请、已关闭、草稿和他人的邀请不打扰。新建 Direct，按 Git 生成的真实 diff 判断价格回归，精确核对文件、行号、边界数量及变更前后的金额；必须实际获取 diff。
- `issue`：本地 HTTP 事件含状态、标签、步骤；仅 open 且精确含 bug。新建 Direct 写并运行一个 node:test；验证零值输入确实被执行，原实现失败、修正后通过、另一错误实现仍失败。换事件 ID 重新激活后按业务编号去重。
- `mail`：在真正的编写 Direct 预先约定线索格式；先测无匹配、多匹配、假布尔和前缀误配。更新 Issue 索引后仅续接编写者；核验新线索字面量、历史约定、私有字段不进入接手提示词、重载后的邮件 ID 去重。
- `deprecated`：轮询本机 HTML，首批与仅同名库/字符串不报，真正受影响才新建 Direct。必须定位别名和普通导入的两个调用位置，排除注释，页面重放不能再次打扰。

除指定交付物，项目文件不得改动。每次只能产生一个正确的目标唤醒，验证实际对话与产物，不能用 active 替代。只比较同一对都成功的编写及全部唤醒 token（不含准备轮）；先看覆盖数，平局至少三对共同通过才用 token 判断。每格仅一次，不推断普遍胜率。不登录真实 GitHub 或邮箱。手写程序控制 `python -B benchmark/ambient-hook/sol/check.py` 只验证四组本地数据、真实接收和验收逻辑，不调用模型，不替代任何样本。
