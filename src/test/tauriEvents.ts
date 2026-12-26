type Handler = (event: { payload: unknown }) => void;

/** Each listen call owns one subscription, even if a callback is reused. */
export function createTauriEvents() {
  const events = new Map<string, Set<Handler>>();
  return {
    async listen(name: string, callback: Handler) {
      const listeners = events.get(name) ?? new Set<Handler>();
      const subscription: Handler = event => callback(event);
      listeners.add(subscription);
      events.set(name, listeners);
      return () => {
        listeners.delete(subscription);
        if (!listeners.size && events.get(name) === listeners) events.delete(name);
      };
    },
    emit(name: string, payload: unknown) {
      for (const listener of [...(events.get(name) ?? [])]) listener({ payload });
    },
    count: (name: string) => events.get(name)?.size ?? 0,
    clear: () => events.clear(),
  };
}
