import { mount, signal, Text, View } from "nsh";
import type { PanelSdk } from "../shell/sdk";
import { PanelAction } from "../ui";
import { createTranslator } from "../i18n";
import { Terminal } from "./Terminal";

function TerminalFixture() {
  const tree = signal("A");
  const status = signal("");
  const settled = signal(false);
  const bLists = signal(0);
  let pair = false;
  let hold = false;
  let release: (() => void) | undefined;
  let gate: Promise<void> | undefined;
  const attachments = signal("");
  let live = false;
  let exited = false;
  let pending: (() => void) | undefined;
  let reconnect = () => {};
  let epoch = 1;
  const connection = () => ({ state: "connected", voice_binding: String(epoch) });
  const sdk = {
    active: () => true,
    connection,
    subscribe(listener: (c: ReturnType<typeof connection>) => void) {
      reconnect = () => { epoch++; listener(connection()); };
      return () => {};
    },
    on: () => () => {},
    async invoke(method: string, params: Record<string, unknown>) {
      const row = { worktree_id: "A", session_id: "real", shell: "sh", created_at: 0, closed: false };
      if (method === "pty.list") {
        status.set(`Listed ${params.worktree_id}`);
        if (params.worktree_id === "B") bLists.set(bLists() + 1);
        if (pair && params.worktree_id === "A") {
          const sessions = [row, { ...row, session_id: "second", shell: "second" }];
          if (live) sessions.push({ ...row, session_id: "third", shell: "third" });
          if (hold) {
            hold = false;
            status.set("List held");
            gate = new Promise<void>(resolve => { release = resolve; });
          }
          // The refresh may already be in flight before the first reply is released.
          if (gate) await gate;
          return { sessions };
        }
        return params.worktree_id === "A" ? { sessions: live ? [row] : [], exited } : { sessions: [] };
      }
      if (method === "pty.attach") {
        if (gate) attachments.set(`${attachments()}/${params.session_id}`);
        return { seq: 1, rows: 4, cols: 30, patch: { title: `screen-${params.session_id}`, rows: [] }, scrollback_len: 0 };
      }
      if (method === "pty.spawn" || method === "pty.close") {
        status.set(`Pending ${method}`);
        await new Promise<void>(resolve => { pending = resolve; });
        settled.set(true);
        live = method === "pty.spawn";
        exited = !live;
        if (pair && live) return { session_id: "third", shell: "third", seq: 0, rows: 4, cols: 30 };
        // A stale spawn result must never select its session, even for one turn.
        return { session_id: "stale", shell: "sh", seq: 0, rows: 4, cols: 30 };
      }
      return {};
    },
  } as unknown as PanelSdk;
  return <View class="flex-1">
    <View class="flex-row">
      <PanelAction label="Switch" onPress={() => tree.set(tree() === "A" ? "B" : "A")} />
      <PanelAction label="Settle" onPress={() => pending?.()} />
      <PanelAction label="Exit" onPress={() => { live = false; exited = true; }} />
      <PanelAction label="Reconnect" onPress={() => reconnect()} />
      <PanelAction label="Pair" onPress={() => { pair = true; reconnect(); }} />
      <PanelAction label="Hold" onPress={() => { hold = true; }} />
      <PanelAction label="Release" onPress={() => release?.()} />
    </View>
    <View class="flex-row">
      <Text>{status()}</Text>
      <Text>{`Attached${attachments()}!`}</Text>
      <Text>{settled() ? `Settled B-${bLists()}` : ""}</Text>
    </View>
    <Terminal worktreeId={tree} sdk={sdk} t={createTranslator(() => "en")} />
  </View>;
}

mount(TerminalFixture);
