export type Change = { session_key: string; kind: string; id: string; revision?: string; run_id?: string };

const identity = (change: Change) => JSON.stringify([change.session_key, change.kind, change.id]);
const decimal = (value?: string): value is string => typeof value === "string" && /^(0|[1-9]\d*)$/.test(value);
export function covers(actual: string | undefined, expected: string | undefined) {
  return decimal(actual) && decimal(expected) && (actual.length > expected.length ||
    (actual.length === expected.length && actual >= expected));
}

export function createReadQueue(flush: (changes: readonly Change[]) => Promise<readonly Change[]>) {
  let pending = new Map<string, Change>();
  let disposed = false, running = false;
  function merge(event: Change) {
    const key = identity(event);
    const existing = pending.get(key);
    if (existing && decimal(existing.revision) && (!decimal(event.revision) || covers(existing.revision, event.revision))) return;
    pending.set(key, event);
  }
  async function drain() {
    let retry = false;
    while (!disposed && pending.size) {
      const batch = pending;
      pending = new Map();
      let reads: readonly Change[];
      try { reads = await flush([...batch.values()]); }
      catch {
        if (disposed) return;
        const incoming = pending.size > 0;
        for (const event of batch.values()) merge(event);
        if (!incoming) break;
        retry = false;
        continue;
      }
      if (disposed) return;
      const seen = new Map(reads.map(read => [identity(read), read.revision]));
      for (const [key, event] of pending) if (covers(seen.get(key), event.revision)) pending.delete(key);
      const incoming = pending.size > 0;
      for (const [key, event] of batch) {
        if (decimal(event.revision) && !covers(seen.get(key), event.revision)) merge(event);
      }
      if (retry && !incoming) break;
      retry = !incoming;
    }
    running = false;
  }
  return {
    push(event: Change) {
      if (disposed) return;
      merge(event);
      if (!running) {
        running = true;
        void Promise.resolve().then(drain);
      }
    },
    dispose() { disposed = true; pending.clear(); },
  };
}
