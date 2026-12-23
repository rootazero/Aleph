import { type Translator, MessageError, messageSignal } from "../i18n";
import { batch, cleanup, horizontalSizeClass, signal, Text, View } from "nsh";
import { PanelModel } from "aleph/panel";
import { newIdempotencyKey } from "../modules/chatIdempotency";
import {
  NavigationRow, PaneFrame, PanelAction, PanelDialog, PanelEmpty, PanelField, PanelInput, PanelRow, PanelSection, PanelStatus,
} from "../ui";
import type { Density } from "./prefs";
import { HOST_UNAVAILABLE, RESOURCE_NOT_FOUND, RpcError, type PanelSdk } from "./sdk";

type Row = { id: string; name: string; description: string | null; created_at: string; is_archived: boolean };
type Detail = Row & { icon: string | null; profile: string; last_active_at: string };
const fields = ["name", "description", "icon"] as const;
type Field = typeof fields[number];
type Draft = Record<Field, string> & { id: string };
type EditBase = Record<Field, string | null> & { id: string };

const draftOf = (detail: Detail | null): Draft => ({
  id: detail?.id ?? "",
  name: detail?.name ?? "",
  description: detail?.description ?? "",
  icon: detail?.icon ?? "",
});
const fieldLabels = {
  name: (t: Translator) => t("gateway.panel.workspace_name"),
  description: (t: Translator) => t("gateway.panel.workspace_description"),
  icon: (t: Translator) => t("gateway.panel.workspace_icon"),
} as const;

export function createWorkspaceEditor() {
  return {
    draft: signal<Draft | null>(null),
    base: signal<EditBase | null>(null),
    detail: signal<Detail | null>(null),
    pendingWrite: signal<{ id: string; unconfirmedCreate: boolean; acknowledged: readonly Field[] } | null>(null),
    occupiedId: signal<string | null>(null),
  };
}

export function GatewayWorkspaces(props: {
  sdk: PanelSdk; t: Translator; density: () => Density;
  editor: ReturnType<typeof createWorkspaceEditor>;
}) {
  const { sdk, editor: { draft, base, detail, pendingWrite, occupiedId } } = props;
  const rows = signal<Row[] | null>(null);
  const includeArchived = signal(false);
  const width = signal(0);
  const wide = () => horizontalSizeClass() !== "compact" && width() >= 610;
  const busy = signal(false);
  const error = messageSignal(props.t);
  const recovered = signal<"workspace" | "available" | null>(null);
  const confirmArchive = signal(false);
  const needsRefresh = () => pendingWrite() !== null;
  const creationIdOccupied = () => !detail() && occupiedId() !== null && draft()?.id.trim() === occupiedId();
  const detailReadFailed = signal(false);
  let disposed = false;
  let refreshPending = false;
  let detailPending = false;
  let recoveryPending = false;
  let openingId: string | null = null;

  const { t } = props;
  const live = () => !disposed && sdk.active();
  const formatTime = (value: string) => new Date(value).toLocaleString(t.locale());
  const conflict = (field: Field) => {
    const current = detail();
    const original = base();
    const local = draft();
    if (!current || !original || !local) return false;
    const remote = draftOf(current)[field];
    return remote !== original[field] && local[field] !== remote;
  };
  const blocked = () => needsRefresh() || detailReadFailed();

  async function readRoster() {
    const archived = includeArchived();
    const params = PanelModel.workspaceListParams(archived) as Record<string, unknown>;
    const roster = PanelModel.workspaceRows(await sdk.invoke("workspace.list", params)) as Row[] | null;
    if (!roster) throw new MessageError(t, { key: "gateway.panel.gateway_returned_an_unreadable_workspace_list", args: undefined });
    if (live() && archived === includeArchived()) rows.set(roster);
  }

  async function fetchDetail(id: string) {
    const params = PanelModel.workspaceRef(id) as Record<string, unknown>;
    const result = PanelModel.workspaceDetail(await sdk.invoke("workspace.get", params)) as Detail | null;
    if (!result || result.id !== id) throw new MessageError(t, { key: "gateway.panel.gateway_returned_an_unreadable_workspace", args: undefined });
    return result;
  }

  async function readDetail(id: string, preserveDraft = false, acknowledged: readonly Field[] = []) {
    try {
      const result = await fetchDetail(id);
      if (!live()) return;
      const remote = draftOf(result);
      const local = preserveDraft ? draft() : null;
      const original = preserveDraft ? base() : null;
      const nextDraft = { ...remote };
      const nextBase: EditBase = { ...remote };
      if (local?.id === id && original?.id === id) {
        for (const field of fields) {
          if (local[field] === remote[field]) continue;
          if (acknowledged.includes(field)) {
            nextDraft[field] = local[field];
            nextBase[field] = null;
          } else if (local[field] !== original[field]) {
            nextDraft[field] = local[field];
            nextBase[field] = original[field];
          }
        }
      }
      batch(() => {
        if (result.is_archived) confirmArchive.set(false);
        detail.set(result);
        draft.set(nextDraft);
        base.set(nextBase);
        detailReadFailed.set(false);
      });
    } catch (failure) {
      if (live() && detail()?.id === id) detailReadFailed.set(true);
      throw failure;
    }
  }

  async function run(operation: () => Promise<void>) {
    if (busy() || !live()) return;
    busy.set(true);
    error.set("");
    try {
      await operation();
    } catch (failure) {
      if (live()) error.set(failure instanceof MessageError ? failure.ref : failure instanceof Error ? failure.message : String(failure));
    } finally {
      if (live()) {
        busy.set(false);
        flushRefresh();
      }
    }
  }

  function flushRefresh() {
    if (!refreshPending || busy() || !live()) return;
    const recovery = recoveryPending ? pendingWrite() : null;
    const id = detailPending ? detail()?.id : undefined;
    refreshPending = detailPending = recoveryPending = false;
    void run(async () => {
      const target = recovery?.id ?? id;
      const readTarget = async () => {
        if (!target) return;
        if (!recovery?.unconfirmedCreate) {
          await readDetail(target, true, recovery?.acknowledged);
          return;
        }
        try {
          await fetchDetail(target);
          return "occupied" as const;
        } catch (failure) {
          if (!(failure instanceof RpcError) || failure.code !== RESOURCE_NOT_FOUND) throw failure;
          return "available" as const;
        }
      };
      const [roster, targetResult] = await Promise.allSettled([readRoster(), readTarget()]);
      if (roster.status === "rejected") throw roster.reason;
      if (targetResult.status === "rejected") throw targetResult.reason;
      if (recovery && live()) {
        if (recovery.unconfirmedCreate) occupiedId.set(targetResult.value === "occupied" ? recovery.id : null);
        pendingWrite.set(null);
        recovered.set(targetResult.value === "occupied" ? null : targetResult.value ?? "workspace");
      }
    });
  }

  function refresh(currentDetail = true, recovery = false) {
    refreshPending = true;
    detailPending ||= currentDetail;
    recoveryPending ||= recovery;
    flushRefresh();
  }

  const offWorkspace = sdk.on("workspace.changed", ({ topic, data }) => {
    if (topic !== "workspace.changed") return;
    const id = (data as { workspace_id?: unknown } | null)?.workspace_id;
    refresh(typeof id !== "string" || id === detail()?.id || id === openingId);
  });
  const offStale = sdk.on("connection.stale", () => refresh());
  cleanup(() => { disposed = true; offWorkspace(); offStale(); });

  function resetEditor() {
    batch(() => {
      confirmArchive.set(false);
      recovered.set(null);
      occupiedId.set(null);
      detail.set(null);
      base.set(null);
      draft.set(null);
      detailReadFailed.set(false);
    });
  }

  function open(id: string) {
    void run(async () => {
      resetEditor();
      openingId = id;
      try {
        await readDetail(id);
      } finally {
        openingId = null;
      }
    });
  }

  function update(field: keyof Draft, value: string) {
    const current = draft();
    if (current) draft.set({ ...current, [field]: value });
  }

  function resolve(field: Field, keepDraft: boolean) {
    const original = base();
    const current = detail();
    if (!original || !current || busy()) return;
    const value = draftOf(current)[field];
    batch(() => {
      base.set({ ...original, [field]: value });
      if (!keepDraft) update(field, value);
    });
  }

  async function write(method: string, id: string, params: unknown, changed: readonly Field[] = []) {
    if (!params || typeof params !== "object") throw new MessageError(t, { key: "gateway.panel.could_not_prepare_workspace_settings", args: undefined });
    recovered.set(null);
    pendingWrite.set({ id, unconfirmedCreate: method === "workspace.create", acknowledged: [] });
    try {
      await sdk.invoke(method, { ...params, idempotency_key: newIdempotencyKey() });
    } catch (failure) {
      if (live()) {
        if (!(failure instanceof RpcError) || failure.code === HOST_UNAVAILABLE) {
          throw new MessageError(t, { key: "gateway.panel.workspace_change_may_have_reached_the_gateway_refresh_to_check", args: undefined });
        }
        pendingWrite.set(null);
      }
      throw failure;
    }
    if (!live()) return;
    pendingWrite.set({ id, unconfirmedCreate: false, acknowledged: changed });
    await readRoster();
    if (!live()) return;
    await readDetail(id, true, changed);
    if (live()) pendingWrite.set(null);
  }

  function save() {
    const local = draft();
    const current = detail();
    if (!local || !local.id.trim() || current?.is_archived || blocked() || creationIdOccupied() || fields.some(conflict)) return;
    const id = local.id.trim();
    const before = draftOf(current);
    const name = current && local.name === before.name ? before.name : local.name.trim() || id;
    const after = { ...local, id, name };
    const changed = (field: Field) => after[field] === before[field] ? null : after[field];
    const edited = fields.filter(field => changed(field) !== null);
    if (current && !edited.length) return;
    void run(async () => {
      if (current) {
        draft.set(after);
        await write("workspace.update", id, PanelModel.workspaceUpdateParams(id, changed("name"), changed("description"), changed("icon")), edited);
      } else {
        await write("workspace.create", id, PanelModel.workspaceCreateParams(id, name, after.description || null, after.icon || null));
      }
    });
  }

  function changeArchiveState(current: Detail) {
    if (blocked() || (!current.is_archived && !confirmArchive())) return;
    void run(async () => {
      await write(current.is_archived ? "workspace.unarchive" : "workspace.archive", current.id, PanelModel.workspaceRef(current.id));
      if (live()) confirmArchive.set(false);
    });
  }

  refresh(true, true);
  return <View class="gap-3" onLayout={({ bounds }) => width.set(bounds.size.width)}>
    <If when={error()}>{(message) => <PanelStatus error message={message()} />}</If>
    <If when={recovered() === "workspace"}><PanelStatus message={t("gateway.panel.workspace_reloaded_after_an_interrupted_change")} /></If>
    <If when={recovered() === "available"}><PanelStatus message={t("gateway.panel.no_saved_workspace_was_found_for_the_interrupted_create_you")} /></If>
    <View class={`${wide() ? "flex-row" : ""} items-start gap-3`}>
      <If when={wide() || !draft()}>
        <PaneFrame role="page" label={t("gateway.panel.workspace_roster")} testID="workspace-roster"
          class={wide() ? "w-64 flex-none" : "w-full"}>
          <PanelSection title={t("gateway.panel.workspace_roster")}>
            <PanelRow>
              <PanelAction label={t("gateway.panel.refresh_workspaces")} onPress={() => refresh(true, true)} disabled={busy()} />
              <PanelAction label={includeArchived() ? t("gateway.panel.hide_archived_workspaces") : t("gateway.panel.show_archived_workspaces")}
                disabled={busy() || needsRefresh()} onPress={() => { includeArchived.set(!includeArchived()); rows.set(null); refresh(false); }} />
              <PanelAction label={t("gateway.panel.new_workspace")} tone="primary" disabled={busy() || blocked() || rows() === null}
                onPress={() => { resetEditor(); draft.set(draftOf(null)); }} />
            </PanelRow>
            <If when={busy() && rows() === null}><PanelStatus message={t("gateway.panel.loading_workspaces")} /></If>
            <If when={rows()?.length === 0 && !busy()}><PanelEmpty text={t("gateway.panel.no_workspaces")} /></If>
            <Each of={rows() ?? []} key={(row) => row.id}>
              {(row) => <NavigationRow label={t("gateway.panel.open_workspace_id", { id: String(row().id) })}
                density={props.density()} selected={detail()?.id === row().id} disabled={busy() || needsRefresh()}
                onPress={() => { if (detail()?.id !== row().id) open(row().id); }}>
                <View class="min-w-0 flex-1 gap-1">
                  <Text class="text-sm text-foreground">{row().name} ({row().id}){row().is_archived ? t("gateway.panel.archived_suffix") : ""}</Text>
                  <If when={row().description}>{(description) => <Text class="text-sm text-muted-foreground">{description()}</Text>}</If>
                  <Text class="text-xs text-muted-foreground">{t("gateway.panel.created")} {formatTime(row().created_at)}</Text>
                </View>
              </NavigationRow>}
            </Each>
          </PanelSection>
        </PaneFrame>
      </If>
      <If when={draft()}>{(local) =>
        <PaneFrame role="page" testID="workspace-detail" label={t("gateway.panel.workspace_details")} class={wide() ? "flex-1" : "w-full"}>
          <PanelSection title={detail() ? t("gateway.panel.workspace_id", { id: String(local().id) }) : t("gateway.panel.create_workspace")}>
            <If when={!wide()}>
              <PanelAction label={t("gateway.panel.back_to_workspaces")} class="self-start" onPress={resetEditor} disabled={busy() || needsRefresh()} />
              <If when={blocked()}><PanelAction label={t("gateway.panel.refresh_workspaces")} class="self-start" onPress={() => refresh(true, true)} disabled={busy()} /></If>
            </If>
            <If when={!detail()}>
              <PanelField label={t("gateway.panel.workspace_identifier")} error={creationIdOccupied()
                ? t("gateway.panel.this_workspace_id_is_already_in_use_choose_another_id") : null}>
                <PanelInput accessibilityLabel={t("gateway.panel.workspace_identifier")} value={local().id} disabled={busy() || blocked()}
                  placeholder={t("gateway.panel.e_g_design_team")} onChange={({ value }) => update("id", value)} />
              </PanelField>
            </If>
            <Each of={fields} key={(field) => field}>{(field) => {
              const label = () => fieldLabels[field()](t);
              return <PanelField label={label()}>
                <PanelInput accessibilityLabel={label()} value={local()[field()]}
                  disabled={busy() || blocked() || detail()?.is_archived === true} onChange={({ value }) => update(field(), value)} />
                <If when={conflict(field())}>
                  <Text class="text-sm text-muted-foreground">{t("gateway.panel.current_value")} {draftOf(detail())[field()] || t("gateway.panel.empty")}</Text>
                  <PanelRow>
                    <PanelAction label={t("gateway.panel.use_current_value_for_label", { label: String(label()) })} disabled={busy() || blocked()} onPress={() => resolve(field(), false)} />
                    <PanelAction label={t("gateway.panel.keep_draft_for_label", { label: String(label()) })} disabled={busy() || blocked()} onPress={() => resolve(field(), true)} />
                  </PanelRow>
                </If>
              </PanelField>;
            }}</Each>
            <If when={detail()}>{(row) => <>
              <Text class="text-sm text-foreground">{row().is_archived ? t("gateway.panel.archived") : t("gateway.panel.active")} · {t("gateway.panel.profile")} {row().profile}</Text>
              <Text class="text-sm text-muted-foreground">{t("gateway.panel.created")} {formatTime(row().created_at)}</Text>
              <Text class="text-sm text-muted-foreground">{t("gateway.panel.last_active")} {formatTime(row().last_active_at)}</Text>
            </>}</If>
            <PanelRow>
              <If when={!detail()?.is_archived}>
                <PanelAction label={t("gateway.panel.save_workspace")} tone="primary" onPress={save}
                  disabled={busy() || blocked() || creationIdOccupied() || !local().id.trim() || fields.some(conflict)} />
              </If>
              <If when={detail()?.is_archived ? detail() : null}>{(row) =>
                <PanelAction label={t("gateway.panel.restore_workspace")} disabled={busy() || blocked()} onPress={() => changeArchiveState(row())} />
              }</If>
              <If when={detail() && !detail()?.is_archived}>
                <PanelAction label={t("gateway.panel.archive_workspace")} tone="danger" disabled={busy() || blocked()} onPress={() => confirmArchive.set(true)} />
              </If>
              <If when={wide()}><PanelAction label={t("gateway.panel.close_editor")} disabled={busy() || needsRefresh()} onPress={resetEditor} /></If>
            </PanelRow>
            <If when={confirmArchive() ? detail() : null}>{(row) =>
              <PanelDialog title={t("gateway.panel.confirm_archive_name", { name: String(row().name) })}
                cancel={{ label: t("gateway.panel.cancel_archive"), run: () => { if (!busy()) confirmArchive.set(false); } }}
                confirm={{ label: t("gateway.panel.confirm_archive"), tone: "danger", disabled: busy() || blocked(),
                  run: () => changeArchiveState(row()) }} />
            }</If>
          </PanelSection>
        </PaneFrame>
      }</If>
    </View>
  </View>;
}
