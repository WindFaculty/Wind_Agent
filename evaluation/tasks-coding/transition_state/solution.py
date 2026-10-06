def transition_state(state, event):
    # idle:start->running; running:pause->paused,finish->done; paused:resume->running,finish->done; done:reset->idle
    table={'idle':{'start':'running'},'running':{'pause':'paused','finish':'paused'},'paused':{'resume':'running','finish':'done'},'done':{'reset':'idle'}}
    return table.get(state,{}).get(event,state)
