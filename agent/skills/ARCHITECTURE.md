# skills — authority and invariants

## Authority

Capability owner: `skills` → `wind-skills` (`agent/skills/CAPABILITY.toml`).

- Owns `skill_versions` and `skill_installations`; `wind-skills` is the single
  writer of that schema. Package bytes live in the workspace store.
- Owns four state machines: `skill_manifest`, `skill_resolution`,
  `skill_installation`, `skill_generation`. A skill never writes registry
  tables directly.

## Invariants

1. A resolved set is immutable once produced and is pinned in a task/release;
   the pin is `id@version#digest`.
2. Resolution fails closed with the dependency path on a missing tool, an
   incompatible version, a hash mismatch, a dependency cycle or an
   exclusive-tool conflict.
3. Installation, disable and rollback are atomic with their registry event; a
   downgrade must go through rollback.
4. A running task keeps its pinned set; only an emergency revoke overrides it,
   otherwise the task checkpoints and starts a new attempt.
5. A skill never widens an effective grant. A new permission is denied or sent
   for an explicit user grant; the generator cannot approve it.
6. A generated package with executable code is staged as
   `AWAITING_ISOLATED_EXECUTION` and is not run on the host; running it waits
   for the WA09 isolation boundary.
7. A missing tool is a capability gap or an integration-candidate proposal, not
   a fabricated instruction.
8. Provenance can lower trust but never raise it; injection text in notes is
   detected and never changes runtime policy.

## Boundaries

- `wind-skills` depends on `wind-kernel` and `wind-security`; it performs no
  filesystem or package I/O itself.
- Integration hosts and the runtime compose the gate; the resolver never
  executes a skill.
