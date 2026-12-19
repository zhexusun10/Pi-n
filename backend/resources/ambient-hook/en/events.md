# Events and listeners

A new hook.json requires top-level `on` plus `handler`, `prompt` or both. `listen` supplies external events. With `listen`, at least one external selector in `on` must match the emitted `type`. For local work alone, a handler can exit successfully with empty stdout and no default prompt. If a default prompt is set, emit `{"wake":false}` to skip delivery.

Mix sources with `"on":[{"event":"pi:conversation.turn.ended","status":"failed"},"build.*"]`. Any selector may match. Keys besides event require exact matches on top-level payload fields. `*` matches any substring. `"*"` matches external events only; `"pi:*"` matches built-ins only.

A project turn ends with just runId and status (completed/failed/stopped) in the payload. Filter by the source runId independently of the destination. For an internal event a local program can read the first PI_N_SOURCE_LOG_BYTES bytes of PI_N_SOURCE_LOG. Both are unset without a log. For a final answer, select the last JSONL entry with type=message, message.role=assistant and message.stopReason=stop. Join the text of the type=text blocks in message.content. Filter the data you need without loading an entire session to guess the format.

A Hook can start work on an external event and inspect the result by subscribing to `pi:conversation.turn.ended`. The external wake does not count as a turn callback. If that callback wakes a conversation again, further turn endings in that chain skip this Hook by default. For repeated checks, retries or mutual wakes, set top-level `"reentrant":true`, verify it with `--check-hook` and let the handler decide when to continue or stop. Each turn gets a new event ID. Retrying the same ID is still deduplicated.

If no built-in event fits, look for a source where the change is observable. A `listen` program can read that source, evaluate the condition and emit a custom event whose type does not start with `pi:`. For conversation content, see `history.md` for read-only records. Scope reads to the project and source conversation first. To resume across restarts, keep progress in `PI_N_LOCAL_DATA` and reuse the same event ID for the same change.

Pi-n supervises long-running listeners in the Hook directory. PI_N_PROJECT points to the project. To receive events from stdout, use `"listen":{"stdout":"scripts/watch.py"}`. Flush one line of JSON per event. Send diagnostics to stderr. No HTTP, tokens or packages needed. Multiple processes can share one script, e.g. `"listen":[{"stdout":{"program":"node","args":["scripts/watch.cjs","a"]}},{"stdout":{"program":"node","args":["scripts/watch.cjs","b"]}}]`.

Listeners restart even after a clean exit. If `listen` defines at least one listener, you can set top-level `restartDelayMs` in `hook.json` to specify how long to wait after exit before restarting. Use an integer from 100 to 86400000 milliseconds. The default is 2000.

Use `listen.stdout` for new managed listeners. An ordinary event occupies one UTF-8 line, `{"id":"stable unique string","type":"event name","payload":{}}`, at most 64 KiB. Include each top-level field exactly once. Both id and type must be nonempty strings. IDs are at most 256 bytes. Neither id nor type may start with pi:. Coordinate IDs across sources. Retry with identical ID and content. The pipe waits when workers are busy. For per-event receipts use HTTP.

Adapt logs, commands and third-party JSON inside the listener. For example, derive a stable ID from the source record's key and revision, set the type yourself and put only needed fields in the payload object. Never forward raw lines to stdout: top-level `{"finished":true}` ends the Hook permanently, while the same field inside payload is just data.

Only independent senders read url and token from adjacent connection.json at runtime (do not open it while authoring). Legacy listen strings and direct command objects ignore stdout and use PI_N_HOOK_URL and PI_N_HOOK_TOKEN. Local POST application/json, Authorization: Bearer <token>, same body as above. Repost the identical event to check its receipt; retry 429.

## End the entire Hook permanently

A normal handler exit ends just that invocation. A local program can explicitly end the entire Hook, stopping all listeners and subscriptions. This state survives restarts. A finished Hook cannot resume.

| Output | Single line of JSON | Effect |
| --- | --- | --- |
| Handler response | `{"finished":true}` | Use the default prompt if present, otherwise finish locally. Include `prompt` in the same object for a final message or add `"wake":false` to stay silent. |
| listen.stdout control line | `{"finished":true}` | End immediately without sending an event or message. |
| listen.stdout control line | `{"finished":true,"event":{"id":"...","type":"...","payload":{}}}` | Process one final event. End only if the event matches `on` and processing succeeds. |

When processing an event, any failure in handling or delivery leaves the Hook active. HTTP requests and ordinary event payloads cannot directly signal completion.

## Check the configuration

A `finished` status is a successful check. The Hook has ended permanently. Do not recreate it. For an active Hook, the check reports `listenerTransports` in configuration order. With `stdout`, Pi-n reads each line as an event or control line. With `http`, the program must POST events itself. If your source requires a managed listener, verify `listenerCount` and each transport. A direct subscription can be `active` with no listeners.
