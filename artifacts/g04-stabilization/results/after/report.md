# G04 benchmark — phase `after`

Models: kira/glm-5.3-flash, kira/glm-5.3-free. Wall cap: 900 s. Same fixtures, same starting workspace, same hidden grader.

| Agent | Runs | Success | Grader | Protected | Timeouts | Median wall (s) | Median model calls | Median tool calls | Median input tok | Median cost ($) |
|---|---|---|---|---|---|---|---|---|---|---|
| opencode | 18 | 18/18 (100%) | 18 | 0 | 0 | 155.875 | 8 | 11 | 0 | 0.0 |
| wind | 18 | 17/18 (94%) | 18 | 0 | 1 | 192.891 | 8 | 12 | 31935 | 0.007 |

| Task | Agent | Run | Success | Grader | Wall (s) | Model | Tool | In tok | Out tok | Cost ($) |
|---|---|---|---|---|---:|---:|---:|---:|---:|---:|
| A-BUG-01 | opencode | 1 | YES | PASS | 111.187 | 7 | 10 | 0 | 0 | 0.0 |
| A-BUG-01 | opencode | 2 | YES | PASS | 235.234 | 10 | 13 | 0 | 0 | 0.0 |
| A-BUG-01 | opencode | 3 | YES | PASS | 472.25 | 10 | 12 | 0 | 0 | 0.0 |
| A-BUG-02 | opencode | 1 | YES | PASS | 180.093 | 10 | 11 | 0 | 0 | 0.0 |
| A-BUG-02 | opencode | 2 | YES | PASS | 187.547 | 12 | 12 | 0 | 0 | 0.0 |
| A-BUG-02 | opencode | 3 | YES | PASS | 219.063 | 15 | 17 | 0 | 0 | 0.0 |
| A-BUG-03 | opencode | 1 | YES | PASS | 45.094 | 5 | 7 | 0 | 0 | 0.0 |
| A-BUG-03 | opencode | 2 | YES | PASS | 39.031 | 6 | 7 | 0 | 0 | 0.0 |
| A-BUG-03 | opencode | 3 | YES | PASS | 39.329 | 6 | 6 | 0 | 0 | 0.0 |
| A-CTX-01 | opencode | 1 | YES | PASS | 36.563 | 6 | 8 | 0 | 0 | 0.0 |
| A-CTX-01 | opencode | 2 | YES | PASS | 107.344 | 7 | 11 | 0 | 0 | 0.0 |
| A-CTX-01 | opencode | 3 | YES | PASS | 57.359 | 6 | 11 | 0 | 0 | 0.0 |
| A-FEAT-02 | opencode | 1 | YES | PASS | 61.921 | 8 | 10 | 0 | 0 | 0.0 |
| A-FEAT-02 | opencode | 2 | YES | PASS | 155.875 | 9 | 12 | 0 | 0 | 0.0 |
| A-FEAT-02 | opencode | 3 | YES | PASS | 83.141 | 7 | 9 | 0 | 0 | 0.0 |
| A-FEAT-04 | opencode | 1 | YES | PASS | 297.984 | 8 | 10 | 0 | 0 | 0.0 |
| A-FEAT-04 | opencode | 2 | YES | PASS | 345.844 | 11 | 13 | 0 | 0 | 0.0 |
| A-FEAT-04 | opencode | 3 | YES | PASS | 273.671 | 11 | 13 | 0 | 0 | 0.0 |
| A-BUG-01 | wind | 1 | YES | PASS | 140.469 | 7 | 8 | 25681 | 5951 | 0.00406699 |
| A-BUG-01 | wind | 2 | YES | PASS | 297.625 | 5 | 8 | 14748 | 14197 | 0.00647326 |
| A-BUG-01 | wind | 3 | YES | PASS | 191.5 | 10 | 12 | 43187 | 8350 | 0.00656406 |
| A-BUG-02 | wind | 1 | YES | PASS | 347.484 | 8 | 14 | 36278 | 14725 | 0.00920494 |
| A-BUG-02 | wind | 2 | YES | PASS | 252.109 | 7 | 9 | 26198 | 12127 | 0.00678888 |
| A-BUG-02 | wind | 3 | YES | PASS | 525.719 | 14 | 21 | 87687 | 25342 | 0.01565498 |
| A-BUG-03 | wind | 1 | YES | PASS | 103.031 | 8 | 14 | 26841 | 3800 | 0.00363015 |
| A-BUG-03 | wind | 2 | YES | PASS | 91.187 | 6 | 9 | 15926 | 3441 | 0.00215757 |
| A-BUG-03 | wind | 3 | YES | PASS | 64.422 | 6 | 8 | 14579 | 2430 | 0.00196132 |
| A-CTX-01 | wind | 1 | YES | PASS | 173.672 | 9 | 16 | 75637 | 5904 | 0.00665923 |
| A-CTX-01 | wind | 2 | YES | PASS | 84.703 | 7 | 15 | 22579 | 3279 | 0.00255675 |
| A-CTX-01 | wind | 3 | YES | PASS | 72.797 | 6 | 9 | 16699 | 2555 | 0.00217722 |
| A-FEAT-02 | wind | 1 | YES | PASS | 535.594 | 14 | 19 | 90891 | 25568 | 0.01705505 |
| A-FEAT-02 | wind | 2 | YES | PASS | 176.157 | 8 | 12 | 31935 | 7893 | 0.00493893 |
| A-FEAT-02 | wind | 3 | YES | PASS | 192.891 | 10 | 11 | 37776 | 8206 | 0.00522344 |
| A-FEAT-04 | wind | 1 | no | PASS | 900.031 | 11 | 14 | 43790 | 41754 | 0.02021154 |
| A-FEAT-04 | wind | 2 | YES | PASS | 314.485 | 9 | 14 | 39145 | 13649 | 0.00843381 |
| A-FEAT-04 | wind | 3 | YES | PASS | 263.047 | 6 | 11 | 23704 | 12774 | 0.00684877 |
