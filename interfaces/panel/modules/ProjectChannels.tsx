import { cleanup, Text, View, List, signal } from "nsh";
import { Button, Input } from "nsh/base";
import { PanelModel } from "aleph/panel";
import { type PanelSdk, RpcError } from "../shell/sdk";

type PeerKind = "group" | "thread";
type Binding = {
  project_id: string;
  channel_id: string;
  peer_kind: PeerKind;
  peer_id: string;
  label: string | null;
};
type BindResult = {
  binding: Binding;
  rescoped_session: "moved" | "nothing_to_move" | "unknown";
};

const bindingKey = (row: Binding) => JSON.stringify([row.channel_id, row.peer_kind, row.peer_id]);
const transcriptStatus: Record<BindResult["rescoped_session"], string> = {
  moved: "Existing conversation history moved to the project.",
  nothing_to_move: "The Gateway found no conversation history to move.",
  unknown: "The Gateway could not confirm the location of existing conversation history.",
};

export function ProjectChannels(props: {
  sdk: PanelSdk;
  projectId: string;
  canWrite: boolean;
  onUnavailable: () => void;
}) {
  const rows = signal<Binding[] | null>(null);
  const error = signal<string | null>(null);
  const notice = signal<string | null>(null);
  const loading = signal(true);
  const writing = signal(false);
  const editing = signal(false);
  const unbinding = signal<Binding | null>(null);
  const channel = signal("");
  const peer = signal("");
  const label = signal("");
  const kind = signal<PeerKind>("group");
  let disposed = false;
  cleanup(() => { disposed = true; });
  const active = () => !disposed && props.sdk.active();

  function report(cause: unknown, message: string) {
    if (cause instanceof RpcError && cause.code === -32009) props.onUnavailable();
    else if (cause instanceof RpcError && cause.code === -32000) error.set("Channel changes require Gateway administrator access.");
    else error.set(message);
  }

  async function load(): Promise<Binding[] | null> {
    rows.set(null);
    error.set(null);
    loading.set(true);
    try {
      const result = await props.sdk.invoke("projects.channel.list", { project_id: props.projectId }) as { bindings: Binding[] };
      if (!active()) return null;
      rows.set(result.bindings);
      return result.bindings;
    } catch (cause) {
      if (active()) report(cause, "Could not load project channels.");
      return null;
    } finally {
      if (active()) loading.set(false);
    }
  }

  async function change(row?: Binding) {
    if (writing() || loading() || !props.canWrite) return;
    const channelId = row?.channel_id ?? channel().trim();
    const peerId = row?.peer_id ?? peer().trim();
    if (!channelId || !peerId) return;
    const address = { channel_id: channelId, peer_id: peerId, peer_kind: row?.peer_kind ?? kind() };
    writing.set(true);
    notice.set(null);
    error.set(null);
    try {
      if (row) {
        const result = await props.sdk.invoke("projects.channel.unbind", {
          ...address, expected_project_id: props.projectId,
        }) as { unbound: boolean };
        if (!active()) return;
        unbinding.set(null);
        const current = await load();
        if (!active() || !current) return;
        if (result.unbound && current.every((binding) => bindingKey(binding) !== bindingKey(row))) {
          notice.set(PanelModel.projectChannelUnbindNotice());
        } else {
          error.set("The binding changed. Review the refreshed channel list.");
        }
      } else {
        const result = await props.sdk.invoke("projects.channel.bind", {
          ...address, project_id: props.projectId, ...(label().trim() ? { label: label().trim() } : {}),
        }) as BindResult;
        if (!active()) return;
        const current = await load();
        if (!active() || !current) return;
        if (result.binding?.project_id !== props.projectId ||
            !current.some((binding) => bindingKey(binding) === bindingKey(result.binding))) {
          error.set("The Gateway did not confirm the saved binding.");
          return;
        }
        editing.set(false);
        channel.set("");
        peer.set("");
        label.set("");
        notice.set(transcriptStatus[result.rescoped_session] ?? transcriptStatus.unknown);
      }
    } catch (cause) {
      if (active()) report(cause, "Could not confirm the channel change.");
    } finally {
      if (active()) writing.set(false);
    }
  }

  void load();
  return <View class="flex-1 gap-2">
    <View class="flex-row flex-wrap items-center gap-2">
      <Text class="font-semibold text-foreground">Project channels</Text>
      <Button disabled={loading() || writing()} onPress={() => { notice.set(null); void load(); }}><Text>Refresh project channels</Text></Button>
      <If when={props.canWrite && !editing()}>
        <Button disabled={loading() || writing() || !!unbinding()} onPress={() => editing.set(true)}><Text>Bind conversation</Text></Button>
      </If>
    </View>
    <If when={loading()}><Text class="text-muted-foreground">Loading channels…</Text></If>
    <If when={error()}>{(message) => <Text class="text-destructive">{message()}</Text>}</If>
    <If when={notice()}>{(message) => <Text class="text-foreground">{message()}</Text>}</If>
    <If when={editing()}>
      <View class="gap-2 rounded border border-border p-3">
        <Input accessibilityLabel="Channel ID" placeholder="Channel ID" value={channel()} readonly={writing()} onChange={({ value }) => channel.set(value)} />
        <Input accessibilityLabel="Conversation ID" placeholder="Conversation ID" value={peer()} readonly={writing()} onChange={({ value }) => peer.set(value)} />
        <Input accessibilityLabel="Channel label" placeholder="Channel label (optional)" value={label()} readonly={writing()} onChange={({ value }) => label.set(value)} />
        <View class="flex-row flex-wrap gap-2">
          <Button disabled={writing() || kind() === "group"} onPress={() => kind.set("group")}><Text>Group</Text></Button>
          <Button disabled={writing() || kind() === "thread"} onPress={() => kind.set("thread")}><Text>Thread</Text></Button>
        </View>
        <Text class="text-muted-foreground">Existing conversation history may move to this project.</Text>
        <View class="flex-row flex-wrap gap-2">
          <Button disabled={writing() || !channel().trim() || !peer().trim()} onPress={() => void change()}><Text>Confirm binding</Text></Button>
          <Button disabled={writing()} onPress={() => editing.set(false)}><Text>Cancel binding</Text></Button>
        </View>
      </View>
    </If>
    <If when={unbinding()}>{(binding) => <View class="gap-2 rounded border border-border p-3">
      <Text>Unbind {binding().label ?? binding().peer_id}?</Text>
      <Text class="text-muted-foreground">{PanelModel.projectChannelUnbindNotice()}</Text>
      <View class="flex-row flex-wrap gap-2">
        <Button disabled={writing()} onPress={() => void change(binding())}><Text>Confirm unbinding</Text></Button>
        <Button disabled={writing()} onPress={() => unbinding.set(null)}><Text>Cancel unbinding</Text></Button>
      </View>
    </View>}</If>
    <If when={rows()}>{(bindings) => <List each={bindings()} class="flex-1"
      keyExtractor={bindingKey} empty={<Text class="text-muted-foreground">No channels bound.</Text>}>
      {(row) => <View class="gap-1 border-b border-border px-2 py-3">
        <Text class="text-foreground">{row().label ?? row().peer_id}</Text>
        <Text class="text-muted-foreground">{row().channel_id} · {row().peer_kind === "group" ? "Group" : "Thread"} · {row().peer_id}</Text>
        <If when={props.canWrite && !editing() && !unbinding()}>
          <Button disabled={writing()} onPress={() => unbinding.set(row())}><Text>Unbind {row().label ?? row().peer_id}</Text></Button>
        </If>
      </View>}
    </List>}</If>
  </View>;
}
