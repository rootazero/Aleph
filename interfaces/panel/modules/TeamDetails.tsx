import type { Translator } from "../i18n";
import { cleanup, Scroll, signal, Text, View } from "nsh";
import { PanelAction, PanelDialog, PanelEmpty, PanelInput, PanelStatus } from "../ui";
import { RESOURCE_NOT_FOUND, RpcError, type PanelSdk } from "../shell/sdk";
import { newIdempotencyKey } from "./chatIdempotency";

type TeamDetail = {
  team: { id: string; name: string; description: string; status: string; leader_id: string };
  members: { agent_id: string; role: string }[];
};

type LifecycleAction = "disband" | "delete";

export function TeamDetails(props: {
  sdk: PanelSdk; teamId: string; t: Translator; inline?: boolean; allowDelete?: boolean;
  onUnavailable: () => void; onName: (name: string) => void; onChanged: () => void;
}) {
  const details = signal<TeamDetail | null>(null);
  const loading = signal(false);
  const error = signal(false);
  const draft = signal<string | null>(null);
  const saving = signal(false);
  const renameError = signal(false);
  const lifecycle = signal<{ action: LifecycleAction; name: string; key: string } | null>(null);
  const lifecycleError = signal(false);
  const title = (action: LifecycleAction) => action === "delete" ? props.t("teams.panel.details_delete_team") : props.t("teams.panel.details_disband_team");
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
      <PanelAction class="self-start" disabled={loading() || saving() || draft() !== null} onPress={() => void load()}
        label={props.t("teams.panel.details_refresh_team_details")} />
      <If when={loading()}><PanelStatus message={props.t("teams.panel.details_loading_team_details")} /></If>
      <If when={error()}><PanelStatus error message={props.t("teams.panel.details_unable_to_read_team_details")} /></If>
      <If when={details()}>{(data) => <View class="gap-2">
        <Text class="text-base font-semibold text-foreground">{data().team.name}</Text>
        <If when={draft() !== null} else={
          <PanelAction class="self-start" onPress={() => draft.set(data().team.name)} label={props.t("teams.panel.details_rename_team")} />
        }>
          <PanelInput accessibilityLabel={props.t("teams.panel.details_team_name")} value={draft() ?? ""} disabled={saving() || renameError()}
            onChange={({ value }) => draft.set(value)} />
          <View class="flex-row flex-wrap gap-2">
            <PanelAction tone="primary" disabled={saving() || !draft()?.trim() || draft()?.trim() === data().team.name} onPress={() => void rename()}
              label={renameError() ? props.t("teams.panel.details_retry_team_rename") : props.t("teams.panel.details_save_team_name")} />
            <PanelAction tone="quiet" disabled={saving()} onPress={() => { draft.set(null); attempt = null; renameError.set(false); }}
              label={renameError() ? props.t("teams.panel.details_close_rename") : props.t("teams.panel.details_cancel_rename")} />
          </View>
          <If when={renameError()}><PanelStatus error message={props.t("teams.panel.details_team_rename_could_not_be_confirmed")} /></If>
        </If>
        <If when={data().team.description}><Text class="text-foreground">{data().team.description}</Text></If>
        <Text class="text-muted-foreground">{props.t("teams.panel.details_status")} · {data().team.status === "disbanded" ? props.t("teams.panel.details_disbanded") : props.t("teams.panel.details_active")}</Text>
        <Text class="text-muted-foreground">{props.t("teams.panel.details_lead")} · {data().team.leader_id}</Text>
        <Text class="text-sm font-semibold text-foreground">{props.t("teams.panel.details_members")}</Text>
        <If when={data().members.length === 0}><PanelEmpty text={props.t("teams.panel.details_no_team_members")} /></If>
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
            }} label={data().team.status === "active" ? props.t("teams.panel.details_disband_team") : props.t("teams.panel.details_delete_team")} />
          </View>
        </If>
      </View>}</If>
      <If when={lifecycle()}>{(request) => <PanelDialog title={title(request().action)}
        cancel={{ label: props.t("common.cancel"), run: closeLifecycle }}
        confirm={{
          label: lifecycleError() ? props.t("teams.panel.details_retry_team_change") : title(request().action),
          tone: "danger", disabled: saving(), run: () => changeTeam(request()),
        }}>
        <Text class="text-sm text-foreground">{request().action === "delete"
          ? props.t("teams.panel.details_permanently_delete_name_and_its_task_history", { name: String(request().name) })
          : props.t("teams.panel.details_disband_name", { name: String(request().name) })}</Text>
        <If when={lifecycleError()}><PanelStatus error message={props.t("teams.panel.details_the_team_change_could_not_be_confirmed")} /></If>
      </PanelDialog>}</If>
    </View>;
  return props.inline ? content : <Scroll class="min-h-0 flex-1">{content}</Scroll>;
}
