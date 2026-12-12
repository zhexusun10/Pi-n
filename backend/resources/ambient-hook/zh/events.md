# 事件与监听

内外部可混用：`"on":[{"event":"pi:conversation.turn.ended","status":"failed"},"build.*"]`。任一匹配即可。过滤对象中除 event 外的键逐一精确匹配 payload 顶层。`*` 匹配任意长度文本；`"*"` 只匹配外部，`"pi:*"` 只匹配内部。

项目一轮工作结束的 payload 只有 runId 和 status（completed/failed/stopped）。按来源 runId 过滤，不要把目标对话当来源。内部事件的本地程序可读实际来源 PI_N_SOURCE_LOG 的前 PI_N_SOURCE_LOG_BYTES 字节，缺少日志时均未设置。JSONL 最终回复取 type=message、message.role=assistant、message.stopReason=stop 的记录中 message.content 数组内 type=text 的 text。按需筛选，不要先把整份日志读进上下文。

定时器、文件或服务监听用常驻程序，cwd 是 Hook 目录，项目路径为 PI_N_PROJECT。推荐 `"listen":{"stdout":"scripts/watch.py"}`，每次输出一行 JSON 并刷新，诊断走 stderr。无需 HTTP、令牌或依赖包。多个进程可共用代码，例如 `"listen":[{"stdout":{"program":"node","args":["scripts/watch.cjs","a"]}},{"stdout":{"program":"node","args":["scripts/watch.cjs","b"]}}]`。程序退出会重启。

每行 `{"id":"稳定且唯一的字符串","type":"事件名","payload":{}}`，UTF-8，最多 64 KiB；id 至多 256 字节，id 和 type 不得以 pi: 开头。不同来源共用去重空间。重发保持 ID 和内容不变，服务忙时管道会等待。需要逐条回执用 HTTP。

独立发送程序在运行时从相邻 connection.json 取 url、token（编写时不要打开）。旧式 listen 直接填脚本路径或命令对象，stdout 被忽略，程序用 PI_N_HOOK_URL、PI_N_HOOK_TOKEN 投递。仅本机 POST application/json，Authorization: Bearer <token>，正文同上。重复投递同一事件查回执，429 可重试。
