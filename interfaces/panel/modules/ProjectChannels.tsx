import { type Translator, type MessageRef, messageSignal } from "../i18n";
import { cleanup, Text, View, List, signal } from "nsh";
import { type PanelSdk, RpcError } from "../shell/sdk";
import { PanelAction, PanelDialog, PanelEmpty, PanelInput, PanelRow, PanelSection, PanelSegmented, PanelStatus } from "../ui";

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
  t: Translator;
  onUnavailable: () => void;
}) {
  const unbindNotice: MessageRef = { key: "projects.panel.the_conversations_existing_transcript_stays_with_the_room_unbinding_stops", args: undefined };
  const transcriptStatus: Record<BindResult["rescoped_session"], MessageRef> = {
    moved: { key: "projects.panel.existing_conversation_history_moved_to_the_project", args: undefined },
    nothing_to_move: { key: "projects.panel.the_gateway_found_no_conversation_history_to_move", args: undefined },
    unknown: { key: "projects.panel.the_gateway_could_not_confirm_the_location_of_existing_conversation", args: undefined },
  };
  const rows = signal<Binding[] | null>(null);
  const error = messageSignal(props.t);
  const notice = messageSignal(props.t);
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

  function report(cause: unknown, message: MessageRef) {
    if (cause instanceof RpcError && cause.code === -32009) props.onUnavailable();
    else if (cause instanceof RpcError && cause.code === -32000) error.set({ key: "projects.panel.channel_changes_require_gateway_administrator_access", args: undefined });
    else error.set(message);
  }

  async function load(): Promise<Binding[] | null> {
    rows.set(null);
    error.set("");
    loading.set(true);
    try {
      const result = await props.sdk.invoke("projects.channel.list", { project_id: props.projectId }) as { bindings: Binding[] };
      if (!active()) return null;
      rows.set(result.bindings);
      return result.bindings;
    } catch (cause) {
      if (active()) report(cause, { key: "projects.panel.could_not_load_project_channels", args: undefined });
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
    notice.set("");
    error.set("");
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
          notice.set(unbindNotice);
        } else {
          error.set({ key: "projects.panel.the_binding_changed_review_the_refreshed_channel_list", args: undefined });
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
          error.set({ key: "projects.panel.the_gateway_did_not_confirm_the_saved_binding", args: undefined });
          return;
        }
        editing.set(false);
        channel.set("");
        peer.set("");
        label.set("");
        notice.set(transcriptStatus[result.rescoped_session] ?? transcriptStatus.unknown);
      }
    } catch (cause) {
      if (active()) report(cause, { key: "projects.panel.could_not_confirm_the_channel_change", args: undefined });
    } finally {
      if (active()) writing.set(false);
    }
  }

  void load();
  return <View class="flex-1 gap-2">
    <PanelRow>
      <Text class="text-sm font-semibold text-foreground">{props.t("projects.panel.project_channels")}</Text>
      <PanelAction tone="quiet" disabled={loading() || writing()} onPress={() => { notice.set(""); void load(); }}
        label={props.t("projects.panel.refresh_project_channels")} />
      <If when={props.canWrite && !editing()}>
        <PanelAction disabled={loading() || writing() || !!unbinding()} onPress={() => editing.set(true)} label={props.t("projects.panel.bind_conversation")} />
      </If>
    </PanelRow>
    <If when={loading()}><PanelStatus message={props.t("projects.panel.loading_channels")} /></If>
    <If when={error()}>{(message) => <PanelStatus error message={message()} />}</If>
    <If when={notice()}>{(message) => <PanelStatus message={message()} />}</If>
    <If when={editing()}>
      <PanelSection>
        <PanelInput accessibilityLabel={props.t("projects.panel.channel_id")} placeholder={props.t("projects.panel.channel_id")} value={channel()} readonly={writing()} onChange={({ value }) => channel.set(value)} />
        <PanelInput accessibilityLabel={props.t("projects.panel.conversation_id")} placeholder={props.t("projects.panel.conversation_id")} value={peer()} readonly={writing()} onChange={({ value }) => peer.set(value)} />
        <PanelInput accessibilityLabel={props.t("projects.panel.channel_label")} placeholder={props.t("projects.panel.channel_label_optional")} value={label()} readonly={writing()} onChange={({ value }) => label.set(value)} />
        <PanelSegmented testIDPrefix="Conversation kind" label={props.t("projects.panel.conversation_kind")} selected={kind()}
          choices={[{ value: "group", label: props.t("projects.panel.group") }, { value: "thread", label: props.t("projects.panel.thread") }]}
          change={(value: PeerKind) => { if (!writing()) kind.set(value); }} />
        <Text class="text-sm text-muted-foreground">{props.t("projects.panel.existing_conversation_history_may_move_to_this_project")}</Text>
        <PanelRow>
          <PanelAction tone="primary" disabled={writing() || !channel().trim() || !peer().trim()} onPress={() => void change()}
            label={props.t("projects.panel.confirm_binding")} />
          <PanelAction disabled={writing()} onPress={() => editing.set(false)} label={props.t("projects.panel.cancel_binding")} />
        </PanelRow>
      </PanelSection>
    </If>
    <If when={unbinding()}>{(binding) => <PanelDialog
      title={props.t("projects.panel.confirm_unbind_peer_id", { peer_id: String(binding().label ?? binding().peer_id) })}
      cancel={{ label: props.t("projects.panel.cancel_unbinding"), run: () => unbinding.set(null) }}
      confirm={{ label: props.t("projects.panel.confirm_unbinding"), tone: "danger", disabled: writing(), run: () => change(binding()) }}>
      <Text class="text-sm text-muted-foreground">{props.t(unbindNotice)}</Text>
    </PanelDialog>}</If>
    <If when={rows()}>{(bindings) => <List each={bindings()} class="flex-1"
      keyExtractor={bindingKey} empty={<PanelEmpty text={props.t("projects.panel.no_channels_bound")} />}>
      {(row) => <View class="gap-1 border-b border-border px-2 py-3">
        <Text class="text-sm text-foreground">{row().label ?? row().peer_id}</Text>
        <Text class="text-xs text-muted-foreground">{row().channel_id} · {row().peer_kind === "group" ? props.t("projects.panel.group") : props.t("projects.panel.thread")} · {row().peer_id}</Text>
        <If when={props.canWrite && !editing() && !unbinding()}>
          <PanelAction tone="danger" class="self-start" disabled={writing()} onPress={() => unbinding.set(row())}
            label={props.t("projects.panel.unbind_peer_id", { peer_id: String(row().label ?? row().peer_id) })} />
        </If>
      </View>}
    </List>}</If>
  </View>;
}
