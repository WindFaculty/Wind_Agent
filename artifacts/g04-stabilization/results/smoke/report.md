# G04 benchmark — phase `smoke`

Model: `openrouter/z-ai/glm-5.3-flash` via OpenRouter. Wall cap: 900 s. Same fixtures, same starting workspace, same hidden grader.

| Agent | Runs | Success | Grader | Protected | Timeouts | Median wall (s) | Median model calls | Median tool calls | Median input tok | Median cost ($) |
|---|---|---|---|---|---|---|---|---|---|---|
| opencode | 1 | 1/1 (100%) | 1 | 0 | 0 | 31.203 | 7 | 8 | 18368 | 0.003 |

| Task | Agent | Run | Success | Grader | Wall (s) | Model | Tool | In tok | Out tok | Cost ($) |
|---|---|---|---|---|---:|---:|---:|---:|---:|---:|
| A-BUG-03 | opencode | 1 | YES | PASS | 31.203 | 7 | 8 | 18368 | 645 | 0.0031223 |
