# 消息去向和模型

省略 target 默认每次新开 Direct。续接写顶层 `"target":"对话 ID"`，也可用 `"target":{"run":"对话 ID"}`，仅限归属项目。已有对话保留执行模式，运行中按 steer 投递。`"current"` 永远指创建草稿时绑定的对话，不随侧栏改变。从 Compile 创建，或选择「续接当前 Direct」时，编写者都是另开的 Direct；`"current"` 仍是原对话。要指定实际编写对话，可从 PI_N_ACTIVE_RUN_ID 读取真实 ID 并写入文件，不要把变量名当 ID。

新开可选 `"target":{"mode":"compile","model":"provider/id","thinking":"high","planner":{"model":"provider/id","thinking":"max"}}`。run 与 mode 互斥。mode 可为 direct 或 compile，planner 仅 Compile 有效。model 和 thinking 分别指定执行模型与思考等级，省略则继承。只有在用户要求覆盖时才查可用值。

按事件选择去向时，handler 可返回 `{"target":"current","prompt":"最终消息"}`。返回的 target 整体替换静态配置，不是合并。动态选择新 Direct 可返回 `"target":{"mode":"direct"}`。仅从预期的可信选项中选择，不照搬外部字段。
