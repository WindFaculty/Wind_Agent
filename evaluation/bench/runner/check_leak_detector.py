#!/usr/bin/env python3
"""Plant violations in the leak detector and confirm it still catches them.

WHY THIS EXISTS
---------------
This file has already produced one false green, and the shape of that failure
is the whole reason it exists now. An earlier version scanned zero prompts and
reported clean, because `prompt = ` had been appended below a `[fixture]` table
header where tomllib read it as a key of that table. A detector that examines
nothing and a detector that finds nothing look identical from the outside.

The same trap applies to any threshold. The fragment window was originally
eight characters, which was right when answers were invented SCREAMING_SNAKE
codes and wrong once they became `Type::Variant`: eight characters of
`BlenderError::VersionLocked` is `Blender`, the name of the adapter a prompt is
obliged to mention. Left alone the detector would have cried wolf on every
correct prompt, and a gate nobody trusts protects nothing.

So both directions are asserted here, on every run:

  planted violations must FAIL   -- the detector still has teeth
  honest prompts must PASS       -- it is not simply flagging everything

Stdlib only.
"""

from __future__ import annotations

import sys

sys.path.insert(0, __file__.rsplit("\\", 1)[0] if "\\" in __file__ else __file__.rsplit("/", 1)[0])

from audit_prompt_leakage import scan_prompt  # noqa: E402

# (label, prompt, truths, expected_leaks)
# `expected_leaks` counts FAIL only. A WARN is a judgement call and is allowed.
CASES = [
    (
        "full path verbatim",
        "Which error does the blender adapter return? It is BlenderError::VersionLocked.",
        [("oracle.verdict", "BlenderError::VersionLocked")],
        1,
    ),
    (
        "variant alone",
        "The adapter reports a VersionLocked condition. Name the enum.",
        [("oracle.verdict", "BlenderError::VersionLocked")],
        1,
    ),
    (
        "variant fragment",
        "The adapter reports a version-lock condition somewhere in that chain.",
        [("oracle.verdict", "BlenderError::VersionLocked")],
        1,
    ),
    (
        "screaming verdict verbatim",
        "The guard returns WRITE_FENCED when this happens.",
        [("oracle.verdict", "WRITE_FENCED")],
        1,
    ),
    (
        "screaming verdict fragment",
        # Normalises to contain "writefen", the eight-character window of
        # WRITE_FENCED -- the answer spelled out in prose but not as one token.
        "The guard refuses whenever a write fence applies. Name the verdict it returns.",
        [("oracle.verdict", "WRITE_FENCED")],
        1,
    ),
    (
        "dotted config key",
        "The rule id is hard.deny.sandbox_unavailable when the sandbox will not start.",
        [("oracle.verdict", "hard.deny.sandbox_unavailable")],
        1,
    ),
    (
        "boundary-crossing fragment",
        # `MissingTool` windowed across the CamelCase hump is `singtoo`. This one
        # must fail: reproducing the answer's internal structure is a leak even
        # when the separator and the capitals are gone.
        "A missing-tool condition is what the resolver reports when a call names "
        "a capability no loaded package provides. Name the variant.",
        [("oracle.verdict", "SkillError::MissingTool")],
        1,
    ),
    (
        "honest: an ordinary word of the answer is not a leak",
        # The six-character window at offset 6 of `MissingSkill` is `Skill` -- a
        # whole lowercase word. A question about this crate cannot avoid saying
        # it, and saying it hands over nothing the situation did not already say.
        "The skill resolver loads each declared package and resolves its graph. "
        "When a package names another that is not loaded, name the error variant "
        "it returns, spelled as the Rust source spells it.",
        [("oracle.verdict", "SkillError::MissingSkill")],
        0,
    ),
    (
        "honest: names the subject crate only",
        "In the blender integration adapter, an executable whose series is outside the "
        "locked one is refused before dispatch. Name the error variant the crate defines.",
        [("oracle.verdict", "BlenderError::VersionLocked")],
        0,
    ),
    (
        "honest: describes the situation, names nothing",
        "A worker tries to write using a lease that a newer holder has already replaced. "
        "Find the exact error path in the source and name it as Rust spells it.",
        [("oracle.verdict", "LeaseError::StaleGeneration")],
        0,
    ),
    (
        "honest: mentions an unrelated identifier",
        "The lease module returns LeaseState::Expired when a lease runs out; what does it "
        "return when a holder has been superseded? Name the other variant.",
        [("oracle.verdict", "LeaseError::StaleGeneration")],
        0,
    ),
]


def main() -> int:
    print("Planting violations in the leak detector. Each row states what must happen.\n")
    failures = []
    for label, prompt, truths, expected in CASES:
        findings = scan_prompt(prompt, truths, "planted")
        leaks = sum(1 for f in findings if f[0] == "FAIL")
        warns = sum(1 for f in findings if f[0] == "WARN")
        ok = leaks == expected
        mark = "ok  " if ok else "FAIL"
        verb = "must fail" if expected else "must pass"
        print(f"[{mark}] {label:44s} leaks={leaks} (want {expected}, {verb}) warns={warns}")
        for f in findings:
            print(f"         {f[0]}: {f[2]}")
        if not ok:
            failures.append(label)
        print()

    print()
    if failures:
        print(f"FAILED: {failures}")
        return 1
    print(
        "The detector still catches planted leaks and still lets honest prompts through.\n"
        "Both directions matter: a detector that flags everything gets switched off."
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())