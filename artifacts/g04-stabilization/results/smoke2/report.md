# G04 benchmark — phase `smoke2`

Model: `openrouter/z-ai/glm-5.3-flash` via OpenRouter. Wall cap: 900 s. Same fixtures, same starting workspace, same hidden grader.

| Agent | Runs | Success | Grader | Protected | Timeouts | Median wall (s) | Median model calls | Median tool calls | Median input tok | Median cost ($) |
|---|---|---|---|---|---|---|---|---|---|---|
| wind | 1 | 1/1 (100%) | 1 | 0 | 0 | 818.157 | 19 | 30 | 132186 | 0.03 |

| Task | Agent | Run | Success | Grader | Wall (s) | Model | Tool | In tok | Out tok | Cost ($) |
|---|---|---|---|---|---:|---:|---:|---:|---:|---:|
| A-BUG-02 | wind | 1 | YES | PASS | 818.157 | 19 | 30 | 132186 | 40807 | 0.03016546 |
