# G04 benchmark — phase `baseline`

Model: `openrouter/z-ai/glm-5.3-flash` via OpenRouter. Wall cap: 900 s. Same fixtures, same starting workspace, same hidden grader.

| Agent | Runs | Success | Grader | Protected | Timeouts | Median wall (s) | Median model calls | Median tool calls | Median input tok | Median cost ($) |
|---|---|---|---|---|---|---|---|---|---|---|
| opencode | 6 | 3/6 (50%) | 5 | 2 | 0 | 87.718 | 11 | 12 | 14147 | 0.004 |
| wind | 6 | 5/6 (83%) | 6 | 0 | 1 | 359.422 | 9 | 16 | 42117 | 0.014 |

| Task | Agent | Run | Success | Grader | Wall (s) | Model | Tool | In tok | Out tok | Cost ($) |
|---|---|---|---|---|---:|---:|---:|---:|---:|---:|
| A-BUG-01 | opencode | 1 | no | PASS | 149.609 | 12 | 15 | 14147 | 2916 | 0.00456022 |
| A-BUG-02 | opencode | 1 | no | FAIL | 129.64 | 11 | 13 | 21111 | 3445 | 0.00462144 |
| A-BUG-03 | opencode | 1 | YES | PASS | 38.141 | 8 | 10 | 10416 | 779 | 0.00192817 |
| A-CTX-01 | opencode | 1 | YES | PASS | 41.36 | 7 | 10 | 4277 | 1034 | 0.00170587 |
| A-FEAT-02 | opencode | 1 | no | PASS | 87.718 | 11 | 12 | 28954 | 2059 | 0.00424237 |
| A-FEAT-04 | opencode | 1 | YES | PASS | 71.468 | 6 | 6 | 9897 | 791 | 0.00162408 |
| A-BUG-01 | wind | 1 | YES | PASS | 250.547 | 11 | 21 | 74745 | 18022 | 0.01759814 |
| A-BUG-02 | wind | 1 | no | PASS | 900.063 | 9 | 12 | 32948 | 47189 | 0.02564436 |
| A-BUG-03 | wind | 1 | YES | PASS | 59.64 | 8 | 11 | 24938 | 1168 | 0.00245017 |
| A-CTX-01 | wind | 1 | YES | PASS | 93.235 | 9 | 20 | 42117 | 4809 | 0.00792639 |
| A-FEAT-02 | wind | 1 | YES | PASS | 359.422 | 9 | 16 | 41599 | 7879 | 0.00738282 |
| A-FEAT-04 | wind | 1 | YES | PASS | 821.235 | 10 | 15 | 47892 | 29621 | 0.01445781 |
