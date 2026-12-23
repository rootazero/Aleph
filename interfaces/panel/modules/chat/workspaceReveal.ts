export type RevealRequest = { session: string; run: string; seq: number; id: string; view: string };
export type RevealState = {
  scope: object;
  eventScope: object;
  session: string | null;
  run: string | null;
  authorized: boolean;
  ready: boolean;
  views: readonly string[];
  lastSeq: number;
  dismissed: ReadonlySet<string>;
  manualView: string | null;
};

export function decideReveal(request: RevealRequest, state: RevealState): "open" | "notify" | "ignore" {
  if (state.scope !== state.eventScope || !state.authorized || !state.ready ||
      !request.session || request.session !== state.session || !request.run || request.run !== state.run ||
      !Number.isSafeInteger(request.seq) || request.seq < 0 || request.seq <= state.lastSeq ||
      !request.id.trim() || state.dismissed.has(request.id) || !state.views.includes(request.view)) return "ignore";
  return state.manualView && state.manualView !== request.view ? "notify" : "open";
}
