# G04 benchmark — phase `after_flash`

Models: kira/glm-5.3-flash. Wall cap: 900 s. Same fixtures, same starting workspace, same hidden grader.

| Agent | Runs | Success | Grader | Protected | Timeouts | Median wall (s) | Median model calls | Median tool calls | Median input tok | Median cost ($) |
|---|---|---|---|---|---|---|---|---|---|---|
| opencode | 18 | 15/18 (83%) | 18 | 3 | 0 | 97.797 | 8 | 10 | 0 | 0.0 |

| Task | Agent | Run | Success | Grader | Wall (s) | Model | Tool | In tok | Out tok | Cost ($) |
|---|---|---|---|---|---:|---:|---:|---:|---:|---:|
| A-BUG-01 | opencode | 1 | YES | PASS | 313.546 | 15 | 18 | 0 | 0 | 0.0 |
| A-BUG-01 | opencode | 2 | no | PASS | 97.797 | 10 | 12 | 0 | 0 | 0.0 |
| A-BUG-01 | opencode | 3 | no | PASS | 113.594 | 8 | 9 | 0 | 0 | 0.0 |
| A-BUG-02 | opencode | 1 | YES | PASS | 102.406 | 8 | 9 | 0 | 0 | 0.0 |
| A-BUG-02 | opencode | 2 | YES | PASS | 149.203 | 12 | 13 | 0 | 0 | 0.0 |
| A-BUG-02 | opencode | 3 | YES | PASS | 89.266 | 10 | 10 | 0 | 0 | 0.0 |
| A-BUG-03 | opencode | 1 | YES | PASS | 54.906 | 7 | 7 | 0 | 0 | 0.0 |
| A-BUG-03 | opencode | 2 | YES | PASS | 19.578 | 4 | 6 | 0 | 0 | 0.0 |
| A-BUG-03 | opencode | 3 | YES | PASS | 20.735 | 5 | 6 | 0 | 0 | 0.0 |
| A-CTX-01 | opencode | 1 | YES | PASS | 53.125 | 6 | 9 | 0 | 0 | 0.0 |
| A-CTX-01 | opencode | 2 | YES | PASS | 35.781 | 6 | 9 | 0 | 0 | 0.0 |
| A-CTX-01 | opencode | 3 | YES | PASS | 43.266 | 7 | 8 | 0 | 0 | 0.0 |
| A-FEAT-02 | opencode | 1 | YES | PASS | 60.781 | 9 | 11 | 0 | 0 | 0.0 |
| A-FEAT-02 | opencode | 2 | no | PASS | 107.031 | 8 | 10 | 0 | 0 | 0.0 |
| A-FEAT-02 | opencode | 3 | YES | PASS | 163.859 | 13 | 15 | 0 | 0 | 0.0 |
| A-FEAT-04 | opencode | 1 | YES | PASS | 111.422 | 10 | 11 | 0 | 0 | 0.0 |
| A-FEAT-04 | opencode | 2 | YES | PASS | 76.906 | 8 | 9 | 0 | 0 | 0.0 |
| A-FEAT-04 | opencode | 3 | YES | PASS | 119.219 | 12 | 13 | 0 | 0 | 0.0 |
