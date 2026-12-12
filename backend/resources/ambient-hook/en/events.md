# Events and listeners

Mix sources with `"on":[{"event":"pi:conversation.turn.ended","status":"failed"},"build.*"]`. Any selector may match. Keys besides event require exact matches on top-level payload fields. `*` matches any substring. `"*"` matches external events only; `"pi:*"` matches built-ins only.

A project turn ends with just runId and status (completed/failed/stopped) in the payload. Filter by the source runId independently of the destination. For an internal event a local program can read the first PI_N_SOURCE_LOG_BYTES bytes of PI_N_SOURCE_LOG; both are unset without a log. For a final answer, select JSONL entries with type=message, message.role=assistant and message.stopReason=stop. Extract text from type=text blocks of message.content. Filter the data you need; do not load an entire session to guess the format.

For timers, files or services use a long-running program in the Hook directory. PI_N_PROJECT points to the project. Prefer `"listen":{"stdout":"scripts/watch.py"}`. Flush one line of JSON per event. Send diagnostics to stderr. No HTTP, tokens or packages needed. Multiple processes can share one script: `"listen":[{"stdout":{"program":"node","args":["scripts/watch.cjs","a"]}},{"stdout":{"program":"node","args":["scripts/watch.cjs","b"]}}]`. Exited listeners restart.

Each UTF-8 line is `{"id":"stable unique string","type":"event name","payload":{}}`, at most 64 KiB. IDs are at most 256 bytes. Neither id nor type may start with pi:. Coordinate IDs across sources; retry with identical ID and content. The pipe waits when workers are busy. For per-event receipts use HTTP.

Only independent senders read url and token from adjacent connection.json at runtime (do not open it while authoring). Legacy listen strings and direct command objects ignore stdout and use PI_N_HOOK_URL and PI_N_HOOK_TOKEN. Local POST application/json, Authorization: Bearer <token>, same body as above. Repost the identical event to check its receipt; retry 429.
