---
name: solution-checking
description: Use whenever you write or change an algorithm, parser, calculation, or any program or function with checkable input and output - test it against a brute force with the solution_check command before saying it is done
requires-tools: solution_check
---

# Solution Checking

1. Read the limits and the exact input/output format. Note the largest input.
2. Write your solution to its target file first. Then write two small files:
   `brute` (obviously correct, slow is fine) and `gen` (reads an integer seed
   from stdin, prints one small random input, using that seed). `brute` must
   solve the problem a different way, usually by trying everything. A copy of
   the solution proves nothing.
   When the task asks for a function or class instead of a program, write a
   small driver per version: read the input (for example one JSON value per
   argument, or one operation per line for a class), call the function, print
   the result. Check the drivers as candidates and brute, and keep the answer
   itself free of the driver code.
3. Run one `run_command` whose whole command is the check (the host runs it,
   not a shell, so no `cd`, pipes or redirects):
   `solution_check --brute .windagent/tmp/brute.py --gen .windagent/tmp/gen.py solution.py`
   For files other than `.py` add `--run "node {file}"` or the like.
   When the task gives examples, put all of them in a JSON list of
   `{"input", "expected"}` and add `--examples .windagent/tmp/examples.json`
   from the first check: they run before the random inputs.
4. On a failure, reason from the smallest failing input, fix the solution and
   check again. If two different approaches disagree, that input decides.
5. When the task allows several correct answers, add `--checker checker.py`.
6. Before answering, run one input of the largest size. If the task states no
   time limit, allow a few seconds. Over the limit means not done. At about
   twice the limit or worse, change the algorithm: start again from the limits
   in the task. Do not tune constants (types, preallocation).

For a new standalone program, a check that passes after the last edit of the
target file is enough evidence: editing scratch files does not make it stale.
Leave `.windagent/tmp/` as it is and report done at once (`orch_done` in a
worker).

Agreement without a brute force or expected output is not proof. You have at
most 4 calls. When they run out, answer with the best version that passed, not
the latest edit.
