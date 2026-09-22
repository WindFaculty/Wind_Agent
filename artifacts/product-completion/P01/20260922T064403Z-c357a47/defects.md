# P01 defects and acceptance-harness corrections

Run: `20260922T064403Z-c357a47`
Candidate: `WORKTREE@c357a473ebf0e28d2b56b9fb7d2862cca3433aef`

## D1 — typed idempotency conflict collapsed to INTERNAL

`turn_id_from_receipt` ignored `receipt.error` and then reported a missing
`turn_id`. It now propagates the durable rejection as `AppError::Rejected`, so a
same-key/different-payload request reports `IDEMPOTENCY_PAYLOAD_MISMATCH`.

## D2 — process fixture could outlive a failed test

The P01 harness now owns `wind-host` through an RAII guard. Drop kills and waits
for the exact child, preventing an assertion failure or timeout from leaking a
host process.

## D3 — crash-window oracle contradicted durable ACK semantics

A05–A07 expected the request itself to fail, although the API durably ACKs
before the asynchronous worker reaches those failpoints. The tests now require
the ACK and deterministically wait for process death before restart/recovery.

## D4 — reconnect oracle requested an event older than its watermark

A09 previously expected `execution.started` after taking a later snapshot. The
test now snapshots while RUNNING, immediately issues cancellation, and verifies
the post-watermark `cancel_requested` and terminal events without gap/duplicate.

## D5 — cancellation race was initiated too late

Extra reads let the short fixture finish before cancellation. Cancellation and
health are now exercised while the operation is demonstrably RUNNING.

## D6 — verifier wire-state expectation used the wrong casing

The acceptance oracle now checks the protocol value `FAILED`, while retaining
the required verifier cause and log assertions.

## Non-gating repository debt

`cargo fmt --all -- --check` reports broad formatting drift that predates and is
outside P01. P01 production/test files were formatted, and all accidental
format-only changes under `course`, `evolution`, and `schedule` were removed.
