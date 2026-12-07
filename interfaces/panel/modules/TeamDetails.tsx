import { cleanup, Scroll, signal, Text, View } from "nsh";
import { Dialog } from "nsh/base";
import { PANEL_DIALOG_BODY, PANEL_DIALOG_FRAME, PanelAction, PanelInput } from "../shell/panelLook";
import { RESOURCE_NOT_FOUND, RpcError, type PanelSdk } from "../shell/sdk";
import { newIdempotencyKey } from "./chatIdempotency";

type TeamDetail = {
  team: { id: string; name: string; description: string; status: string; leader_id: string };
  members: { agent_id: string; role: string }[];
};

type LifecycleAction = "disband" | "delete";

export function TeamDetails(props: {
  sdk: PanelSdk; teamId: string; chinese: () => boolean; inline?: boolean; allowDelete?: boolean;
  onUnavailable: () => void; onName: (name: string) => void; onChanged: () => void;
}) {
  const t = (en: string, zh: string) => props.chinese() ? zh : en;
  const details = signal<TeamDetail | null>(null);
  const loading = signal(false);
  const error = signal(false);
  const draft = signal<string | null>(null);
  const saving = signal(false);
  const renameError = signal(false);
  const lifecycle = signal<{ action: LifecycleAction; name: string; key: string } | null>(null);
  const lifecycleError = signal(false);
  const title = (action: LifecycleAction) => action === "delete" ? t("Delete team", "删除团队") : t("Disband team", "解散团队");
  const closeLifecycle = () => { if (!saving()) lifecycle.set(null); };
  let attempt: { name: string; key: string } | null = null;
  let disposed = false;
  cleanup(() => { disposed = true; });
  const current = () => props.sdk.active() && !disposed;

  async function readDetails() {
    const reply = await props.sdk.invoke("teams.get", {
      team_id: props.teamId, include_tasks: false,
    }) as TeamDetail;
    if (reply?.team?.id !== props.teamId || typeof reply.team.name !== "string" || !Array.isArray(reply.members)) {
      throw new Error("Invalid team details response.");
    }
    return reply;
  }

  async function load() {
    if (loading() || draft() !== null) return;
    details.set(null);
    error.set(false);
    loading.set(true);
    try {
      const reply = await readDetails();
      if (current()) {
        details.set(reply);
        props.onName(reply.team.name);
      }
    } catch (failure) {
      if (!current()) return;
      if (failure instanceof RpcError && failure.code === RESOURCE_NOT_FOUND) props.onUnavailable();
      else error.set(true);
    } finally {
      if (current()) loading.set(false);
    }
  }

  async function rename() {
    const name = draft()?.trim();
    if (!current() || !name || name === details()?.team.name || saving()) return;
    attempt ??= { name, key: newIdempotencyKey() };
    saving.set(true);
    renameError.set(false);
    try {
      const reply = await props.sdk.invoke("teams.rename", {
        team_id: props.teamId, name: attempt.name, idempotency_key: attempt.key,
      }) as { ok?: unknown };
      if (!current()) return;
      if (reply?.ok !== true) throw new Error("Invalid team rename response.");
      const updated = await readDetails();
      if (!current()) return;
      details.set(updated);
      props.onName(updated.team.name);
      draft.set(null);
      attempt = null;
    } catch (failure) {
      if (!current()) return;
      if (failure instanceof RpcError && failure.code === RESOURCE_NOT_FOUND) props.onUnavailable();
      else renameError.set(true);
    } finally {
      if (current()) saving.set(false);
    }
  }

  async function changeTeam(request: NonNullable<ReturnType<typeof lifecycle>>) {
    if (!current() || saving() || lifecycle() !== request) return;
    saving.set(true);
    lifecycleError.set(false);
    try {
      const result = await props.sdk.invoke(`teams.${request.action}`, {
        team_id: props.teamId, idempotency_key: request.key,
      }) as { success?: boolean };
      if (result?.success !== true) throw new Error("Invalid team lifecycle response.");
      if (!current()) return;
      if (request.action === "disband") {
        const updated = await readDetails();
        if (!current()) return;
        if (updated.team.status !== "disbanded") throw new Error("Team disband was not confirmed.");
        details.set(updated);
        props.onName(updated.team.name);
      }
      lifecycle.set(null);
      props.onChanged();
    } catch (failure) {
      if (!current()) return;
      if (failure instanceof RpcError && failure.code === RESOURCE_NOT_FOUND) props.onUnavailable();
      else lifecycleError.set(true);
    } finally {
      if (current()) saving.set(false);
    }
  }

  void load();
  const content = <View class="gap-3 p-2">
      <PanelAction class="self-start" disabled={loading() || saving() || draft() !== null} onPress={() => void load()}><Text>{t("Refresh team details", "刷新团队详情")}</Text></PanelAction>
      <If when={loading()}><Text class="text-muted-foreground">{t("Loading team details…", "正在加载团队详情…")}</Text></If>
      <If when={error()}><Text class="text-destructive">{t("Unable to read team details.", "无法读取团队详情。")}</Text></If>
      <If when={details()}>{(data) => <View class="gap-2">
        <Text class="font-semibold text-foreground">{data().team.name}</Text>
        <If when={draft() !== null} else={
          <PanelAction class="self-start" onPress={() => draft.set(data().team.name)}><Text>{t("Rename team", "重命名团队")}</Text></PanelAction>
        }>
          <PanelInput accessibilityLabel={t("Team name", "团队名称")} value={draft() ?? ""} disabled={saving() || renameError()}
            onChange={({ value }) => draft.set(value)} />
          <View class="flex-row flex-wrap gap-2">
            <PanelAction tone="primary" disabled={saving() || !draft()?.trim() || draft()?.trim() === data().team.name} onPress={() => void rename()}>
              <Text>{renameError() ? t("Retry team rename", "重试重命名") : t("Save team name", "保存团队名称")}</Text>
            </PanelAction>
            <PanelAction tone="quiet" disabled={saving()} onPress={() => { draft.set(null); attempt = null; renameError.set(false); }}>
              <Text>{renameError() ? t("Close rename", "关闭重命名") : t("Cancel rename", "取消重命名")}</Text>
            </PanelAction>
          </View>
          <If when={renameError()}><Text class="text-destructive">{t("Team rename could not be confirmed.", "无法确认团队名称已变更。")}</Text></If>
        </If>
        <If when={data().team.description}><Text class="text-foreground">{data().team.description}</Text></If>
        <Text class="text-muted-foreground">{t("Status", "状态")} · {data().team.status === "disbanded" ? t("Disbanded", "已解散") : t("Active", "活跃")}</Text>
        <Text class="text-muted-foreground">{t("Lead", "组长")} · {data().team.leader_id}</Text>
        <Text class="font-semibold text-foreground">{t("Members", "成员")}</Text>
        <If when={data().members.length === 0}><Text class="text-muted-foreground">{t("No team members.", "暂无团队成员。")}</Text></If>
        <Each of={data().members} key={(member) => member.agent_id}>{(row) =>
          <View class="flex-row flex-wrap justify-between gap-2 border-b border-border py-2">
            <Text class="text-foreground">{row().agent_id}</Text>
            <Text class="text-muted-foreground">{row().role}</Text>
          </View>}
        </Each>
        <If when={draft() === null && (data().team.status === "active" || (props.allowDelete && data().team.status === "disbanded"))}>
          <View class="flex-row flex-wrap gap-2 border-t border-border pt-2">
            <PanelAction tone="danger" disabled={saving()} onPress={() => {
              lifecycleError.set(false);
              lifecycle.set({ action: data().team.status === "active" ? "disband" : "delete", name: data().team.name, key: newIdempotencyKey() });
            }}><Text>{title(data().team.status === "active" ? "disband" : "delete")}</Text></PanelAction>
          </View>
        </If>
      </View>}</If>
      <If when={lifecycle()}>{(request) => <Dialog open role="alertdialog" class={PANEL_DIALOG_FRAME} animation="none" backdropClass="bg-black/40"
        closeOnBackdropPress={false} accessibilityLabel={title(request().action)} onCancel={closeLifecycle}
        onOpenChange={({ open }) => { if (!open) closeLifecycle(); }}>
        <View class={PANEL_DIALOG_BODY}>
          <Text class="text-lg font-semibold text-foreground">{title(request().action)}</Text>
          <Text class="text-foreground">{request().action === "delete"
            ? t(`Permanently delete ${request().name} and its task history?`, `永久删除 ${request().name} 及其任务历史？`)
            : t(`Disband ${request().name}?`, `解散 ${request().name}？`)}</Text>
          <If when={lifecycleError()}><Text class="text-destructive">{t("The team change could not be confirmed.", "无法确认团队状态已变更。")}</Text></If>
          <View class="flex-row flex-wrap justify-end gap-2">
            <PanelAction tone="quiet" disabled={saving()} onPress={closeLifecycle}><Text>{t("Cancel", "取消")}</Text></PanelAction>
            <PanelAction tone="danger" disabled={saving()} onPress={() => void changeTeam(request())}>
              <Text class="text-destructive">{lifecycleError() ? t("Retry team change", "重试团队变更") : title(request().action)}</Text>
            </PanelAction>
          </View>
        </View>
      </Dialog>}</If>
    </View>;
  return props.inline ? content : <Scroll class="min-h-0 flex-1">{content}</Scroll>;
}
