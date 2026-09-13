# wind-tool-runtime — architecture

## Role after P06

```text
core/tooling/wind-tooling      platform/wind-platform
        │  semantics                   │  mechanics
        └────────────┬────────────────┘
                     ▼
          crates/wind-tool-runtime          (adapter/bridge)
   registry + tools + the single pipeline
                     │
                     ▼
              policy / approval / sandbox / storage / events / workspace
```

The pipeline is split into capability-shaped modules (`mod` = authority order,
`execution` = side effect + receipt, `ledger` = persistence/CAS, `reconcile` =
crash recovery, `events` = atomic event append).

## Pipeline invariants

1. **One path** — model, CLI and verification all dispatch through
   `ToolPipeline`; there is no second executor entry.
2. **Dispatch marker first** — `DISPATCHING` + attempt marker + dispatching
   event commit before the side effect; recovery resolves in-flight
   operations to `OUTCOME_UNKNOWN` without replay.
3. **Stale transitions are silent** — the only terminal-event publish sites
   require `TransitionResult { changed: true }`; a stale actor returns an
   invariant error instead of claiming the outcome.
4. **Approval is revalidated at dispatch** — identity, hash, expiry and
   one-shot are checked in the same transaction that flips the operation to
   `DISPATCHING`.
5. **Platform mechanics stay out** — no `windows_sys` import lives here; the
   process vocabulary is re-exported from `wind-platform`.

## Errors

`ToolError` is the adapter vocabulary. `PlatformError` is mapped
variant-by-variant so pre-P06 display strings and `ErrorCode` mappings do not
change; `ToolArgumentError` maps back to the compatibility `ContractError`
shapes where the old bridge exposed them.
