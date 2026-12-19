# 用现有文件和程序生成消息

只组合输入，直接用 prompt 对象，不加 handler。用户禁止新增脚本时也不要在 Hook 目录新增脚本或写内联包装程序。

```json
{"on":"ready","prompt":{"text":"{{payload.name}}\n{{inputs.a}}\n{{inputs.b}}","inputs":{"a":{"file":"路径"},"b":{"program":"程序","args":["参数"]}}}}
```

文件为 UTF-8，命令取 stdout；路径相对项目或绝对。命令的 stdin 是完整事件 JSON。无隐式 shell，不在路径或参数中插值。按引用顺序每个输入只取一次，重复引用复用同一值。命令合计 120 秒。命令输出超过 20 KiB、文件或最终消息超过 50 KiB，提供预览和可 grep 的全文路径。任务放在长输出前面。

静态 prompt 还可用 {{event.id}}、{{event.type}}、{{payload.点分字段}}、{{hook.dir}}。数组下标从 0 开始，例如 {{payload.items.0.name}} 取第一项的 name。字符串原样插入，其他值为 JSON，不二次展开。缺字段或取值失败不唤醒。

若必须把 handler 与静态 prompt 组合：stdout 为空仍会发静态 prompt；跳过必须输出 {"wake":false}。输出 {"data":{"x":1}} 给模板 {{data.x}} 供值。输出 {"prompt":"原文"} 则绕过模板和所有 inputs，直接使用原文。控制 JSON 不能超过 8 MiB。不要把外部输入直接当命令、路径或投递目标。
