---
name: solution-checking
description: Use when a task asks you to write an algorithm - a program that reads input and prints output, or a function or class - write a brute force and an input generator, then let solution_check find a failing case before you answer
requires-tools: solution_check
---

# Solution Checking

1. Read the limits and the exact input/output format. Note the largest input.
2. Write three small files: `brute` (obviously correct, slow is fine), `gen`
   (reads an integer seed from stdin, prints one small random input, using that
   seed) and your solution.
   When the task asks for a function or class instead of a program, write a
   small driver per version: read the input (for example one JSON value per
   argument, or one operation per line for a class), call the function, print
   the result. Check the drivers as candidates and brute, and keep the answer
   itself free of the driver code.
3. Call `solution_check` with the public examples, `generator` and `brute`.
4. On a failure, reason from the smallest failing input, fix the solution and
   check again. If two different approaches disagree, that input decides.
5. When the task allows several correct answers, pass a `checker`.
6. Before answering, run one input of the largest size to check the time limit.

Agreement without a brute force or expected output is not proof. You have at
most 4 calls. When they run out, answer with the best version that passed, not
the latest edit.
