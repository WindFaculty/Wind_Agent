import type { Handlers } from "../server";

export const eventHandlers = {
  "event.subscribe": ({ topics }, { host, owner, sink, after }) => {
    const subscription = host.bus.subscribe(owner, sink, topics);
    after(subscription.replay);
    return { topics: subscription.topics };
  },
  "event.unsubscribe": ({ topics }, { host, owner }) => {
    host.bus.unsubscribe(owner, topics);
    return {};
  },
} satisfies Handlers;
