import { signal } from "nsh";

// The state of one user-started request (Save, Apply, Retry): a small finite
// state machine every kit button can show. It makes a double press
// harmless (idempotent start) and keeps a stale reply from overwriting a
// newer one (each run carries a generation; only the current one lands).

export type AsyncState =
  | { phase: "idle" }
  | { phase: "pending" }
  | { phase: "saved" }
  | { phase: "failed"; reason: string };

export type AsyncAction<T> = {
  state: () => AsyncState;
  /** Run, or return the run already in flight. Resolves `undefined` on failure or when abandoned. */
  start(): Promise<T | undefined>;
  /** Back to idle; a run still in flight is abandoned and its reply ignored. */
  reset(): void;
};

const SAVED_FOR_MS = 1500;

export function createAsyncAction<T>(run: () => Promise<T>, options: { savedFor?: number } = {}): AsyncAction<T> {
  const state = signal<AsyncState>({ phase: "idle" });
  const savedFor = options.savedFor ?? SAVED_FOR_MS;
  let generation = 0;
  let inFlight: Promise<T | undefined> | null = null;
  let savedTimer: ReturnType<typeof setTimeout> | undefined;

  function clearSavedTimer() {
    if (savedTimer !== undefined) clearTimeout(savedTimer);
    savedTimer = undefined;
  }

  function start(): Promise<T | undefined> {
    if (inFlight) return inFlight;
    clearSavedTimer();
    const current = ++generation;
    state.set({ phase: "pending" });
    const attempt = Promise.resolve()
      .then(run)
      .then(
        (value) => {
          if (current !== generation) return undefined;
          inFlight = null;
          state.set({ phase: "saved" });
          savedTimer = setTimeout(() => {
            if (current === generation) state.set({ phase: "idle" });
          }, savedFor);
          return value;
        },
        (error: unknown) => {
          if (current !== generation) return undefined;
          inFlight = null;
          state.set({ phase: "failed", reason: error instanceof Error ? error.message : String(error) });
          return undefined;
        },
      );
    inFlight = attempt;
    return attempt;
  }

  function reset() {
    generation += 1;
    inFlight = null;
    clearSavedTimer();
    state.set({ phase: "idle" });
  }

  return { state, start, reset };
}
