export type Change = { session_key: string; kind: string; id: string; revision?: string; run_id?: string };

const identity = (change: Change) => JSON.stringify([change.session_key, change.kind, change.id]);
export const isRevision = (value?: string): value is string => typeof value === "string" && /^(0|[1-9]\d*)$/.test(value);
export function covers(actual: string | undefined, expected: string | undefined) {
  return isRevision(actual) && isRevision(expected) && (actual.length > expected.length ||
    (actual.length === expected.length && actual >= expected));
}

export function createReadQueue(flush: (changes: readonly Change[]) => Promise<readonly Change[]>) {
  // An unversioned invalidation can only be covered by a read started after it.
  let pending = new Map<string, Change>();
  let unversioned = new Map<string, Change>();
  let disposed = false, running = false;
  function merge(event: Change) {
    const key = identity(event);
    if (!isRevision(event.revision)) unversioned.set(key, event);
    else if (!covers(pending.get(key)?.revision, event.revision)) pending.set(key, event);
  }
  async function drain() {
    const best = new Map<string, string | undefined>();
    while (!disposed && (pending.size || unversioned.size)) {
      const batch = new Map([...unversioned, ...pending]);
      const checks = unversioned;
      pending = new Map();
      unversioned = new Map();
      let reads: readonly Change[];
      try { reads = await flush([...batch.values()]); }
      catch {
        if (disposed) return;
        const incoming = pending.size || unversioned.size;
        for (const event of batch.values()) merge(event);
        for (const event of checks.values()) merge(event);
        if (!incoming) break;
        continue;
      }
      if (disposed) return;
      const seen = new Map(reads.map(read => [identity(read), read.revision]));
      for (const [key, event] of pending) if (covers(seen.get(key), event.revision)) pending.delete(key);
      let again = pending.size > 0 || unversioned.size > 0;
      for (const [key, event] of batch) {
        const actual = seen.get(key);
        if (!isRevision(event.revision) || covers(actual, event.revision)) continue;
        merge(event);
        if (!best.has(key) || (isRevision(actual) && !covers(best.get(key), actual))) {
          best.set(key, actual);
          again = true;
        }
      }
      if (!again) break;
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
    dispose() { disposed = true; pending.clear(); unversioned.clear(); },
  };
}
