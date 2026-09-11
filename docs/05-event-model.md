# Event Model

```text
session.created
session.started
session.resumed
session.forked
session.paused
session.cancelled
session.completed
session.failed

turn.created
turn.started
turn.completed
turn.failed

task.created
task.queued
task.claimed
task.started
task.blocked
task.retrying
task.completed
task.failed

agent.created
agent.spawned
agent.started
agent.message.sent
agent.waiting
agent.resumed
agent.completed
agent.failed
agent.cancelled

plan.requested
plan.received
plan.validated
plan.rejected
plan.updated

intelligence.started
intelligence.requested
intelligence.completed
intelligence.timeout
intelligence.crashed
intelligence.restarted

model.request.started
model.stream.started
model.token.received
model.tool_call.received
model.request.completed
model.request.failed

tool.call.requested
tool.call.validated
tool.call.approval_required
tool.call.started
tool.call.completed
tool.call.failed

approval.requested
approval.granted
approval.denied
approval.expired

workspace.created
workspace.checkpoint.created
workspace.diff.created
workspace.rollback.completed

artifact.created
artifact.updated
artifact.finalized

verification.started
verification.passed
verification.failed

recovery.started
recovery.retry
recovery.replan
recovery.rollback
recovery.escalated
recovery.completed
recovery.failed
```
