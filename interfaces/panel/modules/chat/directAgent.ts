import type { Translator } from "../../i18n";
import { batch, computed, effect, signal, untracked, type Signal } from "nsh";
import { HOST_UNAVAILABLE, RpcError, type PanelSdk, type SwitchBlock } from "../../shell/sdk";
import type { AgentSuggestion } from "./AgentSuggestions";
import { matchMention } from "./mention";

export type SwitchReason = SwitchBlock | "conflict" | "forbidden" | "unavailable" | "unknown" | "unsupported";
const messages: Record<SwitchReason, (t: Translator) => string> = {
  shared: t => t("chat_controls.switch_shared"),
  unknown_origin: t => t("chat_controls.switch_unknown_origin"),
  read_only: t => t("chat_controls.switch_read_only"),
  running: t => t("chat_controls.switch_running"),
  approval: t => t("chat_controls.switch_approval"),
  queue: t => t("chat_controls.switch_queue"),
  uncertain: t => t("chat_controls.switch_uncertain"),
  continuation: t => t("chat_controls.switch_continuation"),
  conflict: t => t("chat_controls.switch_conflict"),
  forbidden: t => t("chat_controls.switch_forbidden"),
  unavailable: t => t("chat_controls.switch_unavailable"),
  unknown: t => t("chat_controls.switch_unknown"),
  unsupported: t => t("chat_controls.switch_unsupported"),
};

export function switchFailure(error: unknown): SwitchReason {
  if (!(error instanceof RpcError) || error.code === HOST_UNAVAILABLE) return "unknown";
  if (error.code === -32601) return "unsupported";
  const reason = (error.data as { reason?: SwitchReason } | null)?.reason;
  return typeof reason === "string" && Object.hasOwn(messages, reason) ? reason : "unknown";
}

export function switchMessage(reason: SwitchReason, t: Translator) {
  return messages[reason](t);
}

type Range = { start: number; end: number };
type PendingMention = Range & { text: string };

export function editDirectMention({ start, end, text }: PendingMention, value: string, selection: Range): PendingMention | null {
  const delta = value.length - text.length;
  if (selection.end <= start + delta && value.endsWith(text.slice(start))) {
    return { start: start + delta, end: end + delta, text: value };
  }
  if (selection.start >= end && value.startsWith(text.slice(0, end))) return { start, end, text: value };
  return null;
}

export function removeDirectMention(text: string, { start, end }: Range, selection: Range) {
  const adjust = (index: number) => index <= start ? index : Math.max(start, index - (end - start));
  return { text: text.slice(0, start) + text.slice(end), selection: { start: adjust(selection.start), end: adjust(selection.end) } };
}

export function createDirectMention(sdk: PanelSdk, draft: Signal<string>, enabled: () => boolean,
  composing: () => boolean, session: () => string | null, draftSelection: () => number) {
  const selection = signal({ start: 0, end: 0 });
  const typed = signal<string | null>(null);
  let pasting = false;
  let pending: PendingMention | null = null;
  function track(range: Range | null) {
    pending = range && { ...range, text: draft() };
  }
  function consume() {
    const range = pending;
    pending = null;
    if (!range || range.text !== draft()) return null;
    const edited = removeDirectMention(range.text, range, selection());
    draft.set(edited.text);
    selection.set(edited.selection);
    return edited;
  }
  const match = computed(() => {
    const { start, end } = selection();
    if (!enabled() || start !== end || typed() !== draft()) return null;
    return matchMention(draft(), start, composing());
  });
  function change(value: string) {
    const delta = value.length - draft().length;
    const next = Math.max(0, Math.min(value.length, pending ? selection().end : selection().end + delta));
    if (pending && value !== draft()) {
      pending = pending.text === draft() ? editDirectMention(pending, value, selection()) : null;
    }
    batch(() => {
      draft.set(value);
      selection.set({ start: next, end: next });
      typed.set(pasting ? null : value);
    });
    pasting = false;
  }
  const searching = computed(() => match() !== null);
  const retry = signal(0);
  const scope = computed(() => ({ session: session(), draft: draftSelection(), retry: retry() }));
  const request = computed(() => ({ scope: scope(), searching: searching() }));
  const roster = signal<{ request: ReturnType<typeof request>; agents: AgentSuggestion[] } | null>(null);
  const failure = signal<ReturnType<typeof request> | null>(null);
  const currentAgents = () => {
    const current = request();
    const list = roster();
    if (!list || list.request.scope !== current.scope) return null;
    return current.searching && list.request !== current ? null : list.agents;
  };
  effect(() => {
    if (!enabled()) return;
    const current = request();
    if (!current.searching && (current.scope.session || untracked(currentAgents))) return;
    void sdk.invoke("agents.list", { runnable_only: true }).then(result => {
      if (!sdk.active() || request() !== current) return;
      const list = result as { agents?: AgentSuggestion[] };
      if (!Array.isArray(list?.agents)) throw new Error("Invalid agent list");
      const agents = list.agents.filter(agent => typeof agent?.id === "string" && agent.id.trim() &&
        (agent.name == null || typeof agent.name === "string"));
      roster.set({ request: current, agents });
      failure.set(null);
    }).catch(() => { if (sdk.active() && request() === current) failure.set(current); });
  });
  return {
    match, selection, change, track, consume, agents: currentAgents,
    failed: () => failure() === request(),
    retry: () => retry.update(n => n + 1),
    paste: (text: string) => { pasting = !!text; },
    dismiss: () => typed.set(null),
  };
}
