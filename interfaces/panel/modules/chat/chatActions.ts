import { PanelModel } from "aleph/panel";
import { newIdempotencyKey } from "../chatIdempotency";
import type { CommandGroup } from "./ChatCommands";

export type ChatAction = {
  id: string;
  names: string[];
  argument_hint: string | null;
  contexts: string[];
  default_keys: string[];
  target: "local" | { authorized: { source: string; internal_id: string } };
};

/** Keep Core's tree for namespace navigation and the mode and thinking metadata. */
export function mergeActions(tree: CommandGroup[], actions?: ChatAction[]): CommandGroup[] {
  const seen = new Set<string>();
  tree = tree.map(group => group.is_namespace ? { ...group, children: group.children?.filter(child => {
    const name = `${group.name} ${child.name}`.toLowerCase();
    if (seen.has(name)) return false;
    seen.add(name);
    return true;
  }) } : group).filter(entry => {
    if (entry.is_namespace) return true;
    const name = entry.name.toLowerCase();
    if (seen.has(name)) return false;
    seen.add(name);
    return true;
  });
  if (!actions) return tree;
  const result = new Map<string, CommandGroup>();
  for (const action of actions) {
    if (!action.contexts.includes("chat") || action.target !== "local") continue;
    for (const name of action.names) {
      const mode = name === "mode" ? tree.find(c => c.name === name && c.mode_action?.kind === "configure") : undefined;
      result.set(name, { name, is_namespace: false, action, mode_action: mode?.mode_action,
        hint: mode?.hint ?? `/${action.names[0]}`, param_hint: action.argument_hint ?? undefined });
    }
  }
  const dynamic = tree.filter(entry => !result.has(entry.name.toLowerCase()));
  return [...result.values(), ...dynamic];
}

type History = { session_key?: string; total?: number | null; active_run?: string | null; messages?: { role?: string; run_id?: string; content?: unknown; text?: unknown; attachments?: unknown[] }[] };
export function lastTurn(history: History) {
  const rows = history.messages ?? [];
  let index = rows.length - 1;
  while (index >= 0 && rows[index].role !== "user") index--;
  if (index < 0) throw new Error("Nothing to undo.");
  const total = history.total ?? rows.length;
  if (!Number.isSafeInteger(total) || total < rows.length) throw new Error("Invalid history window");
  const row = rows[index];
  const text = row.text ?? row.content;
  const reply = rows.slice(index + 1).findLast(message => message.role === "assistant");
  const prompt = history.total != null && !history.active_run && row.run_id && row.run_id === reply?.run_id && typeof text === "string" && !row.attachments?.length
    ? { run: row.run_id, text } : null;
  return { keep_count: total - rows.length + index, prompt };
}

export type ActionHost = {
  session: string | null;
  current(): boolean;
  invoke(method: string, params: Record<string, unknown>): Promise<unknown>;
  reload(): Promise<void>;
  beforeNew(topic: string, create: () => Promise<string | undefined>): Promise<{ key: string; current(): boolean } | null>;
  select(session: string, current: () => boolean): void;
  checkedPrompt(prompt: { run: string; text: string } | null): string;
  retry(text: string, receipt?: string): Promise<void>;
  retryReceipt(): string | undefined;
  stop(): Promise<void>;
  quit(): Promise<void>;
  providers(query: string, ids: string[]): void;
  view(name: string, arg: string): void;
};

/** The host owns the view, Core owns the session and validates every mutation. */
export async function dispatchAction(host: ActionHost, action: ChatAction, arg: string): Promise<string | void | false> {
  if (action.target !== "local" || !host.current()) throw new Error("Action unavailable");
  const name = action.names[0];
  if (action.id !== `chat.${name}` || (!action.argument_hint && arg)) throw new Error(`Invalid /${name} arguments`);
  if (["detail", "diff", "tools", "todo", "memory-mode"].includes(name)) arg = arg.toLowerCase();
  const session_key = host.session;
  function session() {
    if (!session_key) throw new Error("No session attached.");
    return { session_key };
  }
  const invoke = async (method: string, params: Record<string, unknown>) => {
    if (!host.current()) throw new Error("Conversation changed");
    const result = await host.invoke(method, params);
    if (!host.current()) throw new Error("Conversation changed");
    return result;
  };
  switch (name) {
    case "quit": return host.quit();
    case "stop": return host.stop();
    case "new": {
      if (arg === "--help" || arg === "-h") return "/new [closing topic]";
      if (!session_key && !arg) return host.view(name, arg);
      const target = await host.beforeNew(arg, async () => {
        if (!host.current()) return;
        const reply = await host.invoke("sessions.new", {
          ...session(), topic: arg || null, idempotency_key: newIdempotencyKey(),
        }) as { new_session_key?: string };
        if (!reply?.new_session_key?.trim() || reply.new_session_key === session_key) throw new Error("Missing new session");
        return reply.new_session_key;
      });
      if (!target?.current() || !host.current()) return false;
      return host.select(target.key, target.current);
    }
    case "usage": return JSON.stringify(await invoke("session.usage", session()));
    case "compress": {
      const result = await invoke("session.compact", { ...session(), ...(arg ? { instructions: arg } : {}) });
      await host.reload();
      return JSON.stringify(result);
    }
    case "undo": case "retry": {
      const history = await invoke("chat.history", session()) as History;
      const turn = lastTurn(history);
      const text = name === "retry" ? host.checkedPrompt(history.session_key === session_key ? turn.prompt : null) : null;
      const receipt = text !== null ? host.retryReceipt() : undefined;
      if (text !== null && receipt) return host.retry(text, receipt);
      await invoke("session.truncate", { ...session(), keep_count: turn.keep_count });
      await host.reload();
      if (text !== null && host.current()) return host.retry(text);
      return "Reverted last turn.";
    }
    case "memory-mode": {
      if (!arg) {
        const history = await invoke("chat.history", { ...session(), limit: 1 }) as { session?: { memory_mode?: string | null } };
        return history.session?.memory_mode ?? "default";
      }
      if (!["on", "off", "default"].includes(arg)) throw new Error("/memory-mode on|off|default");
      await invoke("sessions.patch", { ...session(), metadata: { memory_mode: arg === "default" ? null : arg } });
      return `memory-mode ${arg}`;
    }
    case "replays": case "replay": {
      if (!arg) {
        const page = await invoke("trace.list", { limit: 10 }) as { traces?: { task_id: string; status: string; event_count: number }[] };
        if (!Array.isArray(page?.traces)) throw new Error("Replay list could not be loaded.");
        return page.traces.map(row => `${row.task_id} · ${row.status} · ${row.event_count}`).join("\n") || "No replays.";
      }
      const replay = await invoke("trace.get", { task_id: arg }) as { task?: { task_id: string }; traces?: unknown[] };
      const rows = replay?.task?.task_id === arg && Array.isArray(replay.traces)
        ? PanelModel.traceRows(replay.traces) as { step: number; row: { content: string } }[] | null : null;
      if (!rows) throw new Error("Replay could not be loaded; the conversation is retained.");
      return [`Replay ${arg}`, ...rows.map(entry => `${entry.step}. ${entry.row.content}`)].join("\n");
    }
    case "providers": {
      const data = await invoke("providers.catalog", { view: "all" });
      const names = PanelModel.matchingChatProviders(data, arg) as string[] | null;
      if (!names) throw new Error("Provider catalogue unreadable");
      if (!names.length) throw new Error("No matching providers");
      return host.providers(arg, names);
    }
    default: return host.view(name, arg);
  }
}
