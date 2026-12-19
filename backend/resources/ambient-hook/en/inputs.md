# Messages from existing files and programs

To combine inputs, use a prompt object without a handler. If no new scripts are allowed, do not write wrappers in the Hook directory or inline either.

```json
{"on":"ready","prompt":{"text":"{{payload.name}}\n{{inputs.a}}\n{{inputs.b}}","inputs":{"a":{"file":"path"},"b":{"program":"executable","args":["argument"]}}}}
```

Inputs read UTF-8 files or command stdout. Paths are absolute or project-relative. Commands receive the full event JSON on stdin. No implicit shell or interpolation in paths or arguments. Each input runs once in first-use order, even when repeated. Commands share 120 seconds. Command output over 20 KiB, files or final messages over 50 KiB get a preview with a path to grep the full text. Put the task before large outputs.

Static prompts also support {{event.id}}, {{event.type}}, {{payload.dotted.path}} and {{hook.dir}}. Array indices start at zero: {{payload.items.0.name}} selects the first item's name. Strings are literal; other values are JSON. No second expansion. A missing field or failed input prevents wake.

If combining a handler with a static prompt, empty stdout still sends the static prompt. To skip, emit {"wake":false}. Emit {"data":{"x":1}} to supply {{data.x}} to the template. Emitting {"prompt":"literal"} bypasses the template and all inputs. Control JSON must fit in 8 MiB. Never use external data directly as commands, paths or destinations.
