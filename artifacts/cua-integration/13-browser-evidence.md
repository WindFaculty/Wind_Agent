# CUA-06 browser evidence

The protocol adapter allowlists pinned Cua browser operation names and rejects an inner structured `isError` result, including a typed refusal code. These are component tests with a recorded fake transport.

No isolated Edge profile owner, exact endpoint/tab binding, `BrowserBackend` translator, deterministic page acceptance, or semantic CDP action exists yet. Real Edge/Web gate: **NOT RUN**. The existing Wind browser fixture still supplies browser mechanics; no personal authenticated profile was touched.
