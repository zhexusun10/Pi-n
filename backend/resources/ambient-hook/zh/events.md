# 事件与监听

新草稿的 `hook.json` 需要顶层 `on`，以及 `handler`、`prompt` 中的至少一项。`listen` 提供外部事件，`on` 选择要处理的事件。使用 `listen` 时，至少一个外部选择器要匹配发出的 `type`。只做本地处理时可单设 `handler`，成功退出并保持 stdout 为空。若另设了默认 `prompt`，要跳过消息就输出 `{"wake":false}`。

内外部可混用：`"on":[{"event":"pi:conversation.turn.ended","status":"failed"},"build.*"]`。任一匹配即可。过滤对象中除 event 外的键逐一精确匹配 payload 顶层。`*` 匹配任意长度文本；`"*"` 只匹配外部，`"pi:*"` 只匹配内部。

项目一轮工作结束的 payload 只有 runId 和 status（completed/failed/stopped）。按来源 runId 过滤，不要把目标对话当来源。内部事件的本地程序可读实际来源 PI_N_SOURCE_LOG 的前 PI_N_SOURCE_LOG_BYTES 字节，缺少日志时均未设置。找最终回复时，取 JSONL 中最后一条 type=message、message.role=assistant、message.stopReason=stop 的记录，拼接 message.content 里 type=text 的 text。按需筛选，不要先把整份日志读进上下文。

同一 Hook 可以用外部事件启动任务，再订阅 `pi:conversation.turn.ended` 验收结果。外部唤醒不算轮结束回调，首次匹配的轮结束会照常投递。若验收后又唤醒了对话，默认不再把同一链上的轮结束送回此 Hook。要连续自检、重试或互相唤醒，在顶层设 `"reentrant":true`，通过 `--check-hook` 核对，由 handler 判断何时继续或停止。每轮有独立事件 ID，同一 ID 重放仍去重。

没有对应的内置事件时，先看哪里能观察到所需的变化。`listen` 可自行读取来源、判断条件并发出自定义事件，类型不以 `pi:` 开头。涉及对话内容时，可按 `history.md` 定位只读记录，先限定本项目和来源对话。需要跨重启接续时，用 `PI_N_LOCAL_DATA` 保存进度，并为同一次变化沿用相同的事件 ID。

Pi-n 在 Hook 目录托管常驻监听程序，项目路径为 PI_N_PROJECT。用 `"listen":{"stdout":"scripts/watch.py"}` 接收程序输出，每次输出一行 JSON 并刷新，诊断走 stderr。无需 HTTP、令牌或依赖包。多个进程可共用代码，例如 `"listen":[{"stdout":{"program":"node","args":["scripts/watch.cjs","a"]}},{"stdout":{"program":"node","args":["scripts/watch.cjs","b"]}}]`。

监听程序即使正常退出也会重启。配置了至少一个 `listen` 监听程序时，可在 `hook.json` 顶层设置 `restartDelayMs`，指定退出后等待多少毫秒再重启。取值为 100 到 86400000 的整数，默认 2000。

新监听器统一用 `listen.stdout`。普通事件每行 `{"id":"稳定且唯一的字符串","type":"事件名","payload":{}}`，UTF-8，最多 64 KiB。三个顶层字段各出现一次。id 和 type 是非空字符串，不得以 pi: 开头，id 至多 256 字节。不同来源共用去重空间。重发保持 ID 和内容不变，服务忙时管道会等待。需要逐条回执用 HTTP。

接入日志、命令或第三方 JSON 时，在监听脚本里转换。比如用来源记录的编号和版本生成稳定 id，自己指定 type，将所需字段放进 payload 对象。不要把原始行直接转发到 stdout：顶层 `{"finished":true}` 会永久结束 Hook，payload 内的同名字段只是数据。

独立发送程序在运行时从相邻 connection.json 取 url、token（编写时不要打开）。旧式 listen 直接填脚本路径或命令对象，stdout 被忽略，程序用 PI_N_HOOK_URL、PI_N_HOOK_TOKEN 投递。仅本机 POST application/json，Authorization: Bearer <token>，正文同上。重复投递同一事件查回执，429 可重试。

## 永久结束整个 Hook

普通 handler 退出只结束本次处理。要停止整个 Hook 的所有监听和订阅，可由本地程序明确发出结束信号。结束状态跨重启保留，不能恢复。

| 输出位置 | 单行 JSON | 效果 |
| --- | --- | --- |
| handler 回包 | `{"finished":true}` | 沿用顶层 prompt，未设置则仅完成本地处理。可在同一对象中指定 `prompt` 发送最后一条消息，或加 `"wake":false` 保持静默。 |
| listen.stdout 控制行 | `{"finished":true}` | 立即结束，不发送事件或消息。 |
| listen.stdout 控制行 | `{"finished":true,"event":{"id":"...","type":"...","payload":{}}}` | 先处理最后一个事件。仅当它匹配 `on` 且处理成功时才结束。 |

有事件时，处理或投递失败都不会结束 Hook。HTTP 请求和普通事件的 payload 不能直接发出结束信号。

## 验收

`finished` 表示 Hook 已永久结束，验收成功，无需重建。启用时，`listenerTransports` 按配置顺序列出监听方式。`stdout` 逐行接收事件或控制行，`http` 要求程序自行 POST。若依赖托管监听程序，核对 `listenerCount` 和各项方式。即便没有监听程序，直接订阅也可以是 `active`。
