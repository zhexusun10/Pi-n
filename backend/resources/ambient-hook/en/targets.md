# Destination and model settings

Omit target for a fresh Direct each time. To continue a conversation in the owning project, set top-level `"target":"conversation ID"` or `"target":{"run":"conversation ID"}`. Existing conversations keep their mode. Active ones receive a steer. `"current"` is bound at draft creation, independent of later sidebar selections. When starting from Compile or choosing Continue this Direct, a separate Direct writes the Hook. `"current"` still means the original conversation. To name the actual writer, read PI_N_ACTIVE_RUN_ID and write the real ID, not the variable name.

New conversations can specify `"target":{"mode":"compile","model":"provider/id","thinking":"high","planner":{"model":"provider/id","thinking":"max"}}`. Use run or mode, never both. Mode is direct or compile. Planner settings require Compile. Model and thinking select the execution profile; omitted settings inherit. Look up choices only for requested overrides.

For per-event routing the handler can emit `{"target":"current","prompt":"final message"}`. A returned target replaces all static destination settings, not a merge. To choose a new Direct dynamically, return `"target":{"mode":"direct"}`. Select only from trusted destinations, not arbitrary external fields.
