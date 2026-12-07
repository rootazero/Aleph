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
export function ProjectChannels(props: {
  sdk: PanelSdk;
  projectId: string;
  canWrite: boolean;
  chinese: () => boolean;
  onUnavailable: () => void;
}) {
  const copy = (zh: string, en: string) => props.chinese() ? zh : en;
  const unbindNotice = () => props.chinese()
    ? "已有会话记录会留在项目房间。解绑后，新消息将停止进入该房间，旧记录也不会迁回。"
    : PanelModel.projectChannelUnbindNotice();
  const transcriptStatus: Record<BindResult["rescoped_session"], string> = {
    moved: copy("已有会话记录已迁入项目。", "Existing conversation history moved to the project."),
    nothing_to_move: copy("网关没有找到可迁移的会话记录。", "The Gateway found no conversation history to move."),
    unknown: copy("网关无法确认已有会话记录的位置。", "The Gateway could not confirm the location of existing conversation history."),
  };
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
    else if (cause instanceof RpcError && cause.code === -32000) error.set(copy("变更渠道需要网关管理员权限。", "Channel changes require Gateway administrator access."));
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
      if (active()) report(cause, copy("无法加载项目渠道。", "Could not load project channels."));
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
          notice.set(unbindNotice());
        } else {
          error.set(copy("绑定已变更。请查看刷新后的渠道列表。", "The binding changed. Review the refreshed channel list."));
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
          error.set(copy("网关未确认已保存的绑定。", "The Gateway did not confirm the saved binding."));
          return;
        }
        editing.set(false);
        channel.set("");
        peer.set("");
        label.set("");
        notice.set(transcriptStatus[result.rescoped_session] ?? transcriptStatus.unknown);
      }
    } catch (cause) {
      if (active()) report(cause, copy("无法确认渠道变更。", "Could not confirm the channel change."));
    } finally {
      if (active()) writing.set(false);
    }
  }

  void load();
  return <View class="flex-1 gap-2">
    <View class="flex-row flex-wrap items-center gap-2">
      <Text class="font-semibold text-foreground">{copy("项目渠道", "Project channels")}</Text>
      <Button disabled={loading() || writing()} onPress={() => { notice.set(null); void load(); }}><Text>{copy("刷新项目渠道", "Refresh project channels")}</Text></Button>
      <If when={props.canWrite && !editing()}>
        <Button disabled={loading() || writing() || !!unbinding()} onPress={() => editing.set(true)}><Text>{copy("绑定会话", "Bind conversation")}</Text></Button>
      </If>
    </View>
    <If when={loading()}><Text class="text-muted-foreground">{copy("正在加载渠道…", "Loading channels…")}</Text></If>
    <If when={error()}>{(message) => <Text class="text-destructive">{message()}</Text>}</If>
    <If when={notice()}>{(message) => <Text class="text-foreground">{message()}</Text>}</If>
    <If when={editing()}>
      <View class="gap-2 rounded border border-border p-3">
        <Input accessibilityLabel={copy("渠道 ID", "Channel ID")} placeholder={copy("渠道 ID", "Channel ID")} value={channel()} readonly={writing()} onChange={({ value }) => channel.set(value)} />
        <Input accessibilityLabel={copy("会话 ID", "Conversation ID")} placeholder={copy("会话 ID", "Conversation ID")} value={peer()} readonly={writing()} onChange={({ value }) => peer.set(value)} />
        <Input accessibilityLabel={copy("渠道名称", "Channel label")} placeholder={copy("渠道名称（可选）", "Channel label (optional)")} value={label()} readonly={writing()} onChange={({ value }) => label.set(value)} />
        <View class="flex-row flex-wrap gap-2">
          <Button disabled={writing() || kind() === "group"} onPress={() => kind.set("group")}><Text>{copy("群组", "Group")}</Text></Button>
          <Button disabled={writing() || kind() === "thread"} onPress={() => kind.set("thread")}><Text>{copy("话题", "Thread")}</Text></Button>
        </View>
        <Text class="text-muted-foreground">{copy("已有会话记录可能会迁入此项目。", "Existing conversation history may move to this project.")}</Text>
        <View class="flex-row flex-wrap gap-2">
          <Button disabled={writing() || !channel().trim() || !peer().trim()} onPress={() => void change()}><Text>{copy("确认绑定", "Confirm binding")}</Text></Button>
          <Button disabled={writing()} onPress={() => editing.set(false)}><Text>{copy("取消绑定", "Cancel binding")}</Text></Button>
        </View>
      </View>
    </If>
    <If when={unbinding()}>{(binding) => <View class="gap-2 rounded border border-border p-3">
      <Text>{copy(`解绑 ${binding().label ?? binding().peer_id}？`, `Unbind ${binding().label ?? binding().peer_id}?`)}</Text>
      <Text class="text-muted-foreground">{unbindNotice()}</Text>
      <View class="flex-row flex-wrap gap-2">
        <Button disabled={writing()} onPress={() => void change(binding())}><Text>{copy("确认解绑", "Confirm unbinding")}</Text></Button>
        <Button disabled={writing()} onPress={() => unbinding.set(null)}><Text>{copy("取消解绑", "Cancel unbinding")}</Text></Button>
      </View>
    </View>}</If>
    <If when={rows()}>{(bindings) => <List each={bindings()} class="flex-1"
      keyExtractor={bindingKey} empty={<Text class="text-muted-foreground">{copy("没有已绑定的渠道。", "No channels bound.")}</Text>}>
      {(row) => <View class="gap-1 border-b border-border px-2 py-3">
        <Text class="text-foreground">{row().label ?? row().peer_id}</Text>
        <Text class="text-muted-foreground">{row().channel_id} · {row().peer_kind === "group" ? copy("群组", "Group") : copy("话题", "Thread")} · {row().peer_id}</Text>
        <If when={props.canWrite && !editing() && !unbinding()}>
          <Button disabled={writing()} onPress={() => unbinding.set(row())}><Text>{copy(`解绑 ${row().label ?? row().peer_id}`, `Unbind ${row().label ?? row().peer_id}`)}</Text></Button>
        </If>
      </View>}
    </List>}</If>
  </View>;
}
