---
name: constraint-checking
description: Use when a writing request states countable or format constraints (length, required or forbidden words, structure, start or end text) - draft, check with text_check, fix only what failed
requires-tools: text_check
---

# Constraint Checking

1. List every constraint in the request, one by one.
2. Write the draft.
3. Call `text_check` with one constraint entry per item that has a matching type.
   Check the others yourself; `unsupported` never means passed.
4. Fix only what failed and keep the rest unchanged. If everything passed, do
   not polish further.
5. Reply with the final text only, with no preface or commentary.

You have at most 3 calls. When they run out, reply with the draft that passed
the most constraints.
