import { batch, cleanup, horizontalSizeClass, signal, Text, View } from "nsh";
import { PanelModel } from "aleph/panel";
import { newIdempotencyKey } from "../modules/chatIdempotency";
import { NavigationRow, PaneFrame } from "./PanelChrome";
import type { Density } from "./prefs";
import { HOST_UNAVAILABLE, RESOURCE_NOT_FOUND, RpcError, type PanelSdk } from "./sdk";
import { SettingsButton, SettingsGroup, SettingsInput, SettingsRow } from "./SettingsControls";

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
  name: ["Workspace name", "工作区名称"],
  description: ["Workspace description", "工作区描述"],
  icon: ["Workspace icon", "工作区图标"],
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
  sdk: PanelSdk; chinese: () => boolean; density: () => Density;
  editor: ReturnType<typeof createWorkspaceEditor>;
}) {
  const { sdk, editor: { draft, base, detail, pendingWrite, occupiedId } } = props;
  const rows = signal<Row[] | null>(null);
  const includeArchived = signal(false);
  const width = signal(0);
  const wide = () => horizontalSizeClass() !== "compact" && width() >= 610;
  const busy = signal(false);
  const error = signal<string | null>(null);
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

  const tr = (english: string, chinese: string) => props.chinese() ? chinese : english;
  const live = () => !disposed && sdk.active();
  const formatTime = (value: string) => new Date(value).toLocaleString(tr("en-US", "zh-CN"));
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
    if (!roster) throw new Error(tr("Gateway returned an unreadable workspace list.", "网关返回了无法读取的工作区列表。"));
    if (live() && archived === includeArchived()) rows.set(roster);
  }

  async function fetchDetail(id: string) {
    const params = PanelModel.workspaceRef(id) as Record<string, unknown>;
    const result = PanelModel.workspaceDetail(await sdk.invoke("workspace.get", params)) as Detail | null;
    if (!result || result.id !== id) throw new Error(tr("Gateway returned an unreadable workspace.", "网关返回了无法读取的工作区。"));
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
    error.set(null);
    try {
      await operation();
    } catch (failure) {
      if (live()) error.set(failure instanceof Error ? failure.message : String(failure));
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
    if (!params || typeof params !== "object") throw new Error(tr("Could not prepare workspace settings.", "无法构造工作区设置。"));
    recovered.set(null);
    pendingWrite.set({ id, unconfirmedCreate: method === "workspace.create", acknowledged: [] });
    try {
      await sdk.invoke(method, { ...params, idempotency_key: newIdempotencyKey() });
    } catch (failure) {
      if (live()) {
        if (!(failure instanceof RpcError) || failure.code === HOST_UNAVAILABLE) {
          throw new Error(tr("Workspace change may have reached the Gateway. Refresh to check the saved state.", "工作区改动可能已到达网关，请刷新检查保存结果。"));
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
    <If when={error()}>{(message) => <Text class="text-destructive">{message()}</Text>}</If>
    <If when={recovered() === "workspace"}><Text accessibilityLiveRegion="polite">{tr("Workspace reloaded after an interrupted change.", "工作区改动中断后已重新读取。")}</Text></If>
    <If when={recovered() === "available"}><Text accessibilityLiveRegion="polite">{tr("No saved workspace was found for the interrupted create. You can save the draft.", "创建中断后未查到已保存的工作区。可以保存草稿。")}</Text></If>
    <View class={`${wide() ? "flex-row" : ""} items-start gap-3`}>
      <If when={wide() || !draft()}>
        <PaneFrame role="page" label={tr("Workspace roster", "工作区列表")} testID="workspace-roster"
          class={wide() ? "w-64 flex-none" : "w-full"}>
          <SettingsGroup title={tr("Workspace roster", "工作区列表")}>
            <SettingsRow>
              <SettingsButton label={tr("Refresh workspaces", "刷新工作区")} onPress={() => refresh(true, true)} disabled={busy()} />
              <SettingsButton label={includeArchived() ? tr("Hide archived workspaces", "隐藏已归档工作区") : tr("Show archived workspaces", "显示已归档工作区")}
                disabled={busy() || needsRefresh()} onPress={() => { includeArchived.set(!includeArchived()); rows.set(null); refresh(false); }} />
              <SettingsButton label={tr("New workspace", "新建工作区")} tone="primary" disabled={busy() || blocked() || rows() === null}
                onPress={() => { resetEditor(); draft.set(draftOf(null)); }} />
            </SettingsRow>
            <If when={busy() && rows() === null}><Text class="text-muted-foreground">{tr("Loading workspaces…", "正在加载工作区…")}</Text></If>
            <If when={rows()?.length === 0 && !busy()}><Text class="text-muted-foreground">{tr("No workspaces.", "暂无工作区。")}</Text></If>
            <Each of={rows() ?? []} key={(row) => row.id}>
              {(row) => <NavigationRow label={tr(`Open workspace ${row().id}`, `打开工作区 ${row().id}`)}
                density={props.density()} selected={detail()?.id === row().id} disabled={busy() || needsRefresh()}
                onPress={() => { if (detail()?.id !== row().id) open(row().id); }}>
                <View class="min-w-0 flex-1 gap-1">
                  <Text class="text-foreground">{row().name} ({row().id}){row().is_archived ? tr(" · Archived", " · 已归档") : ""}</Text>
                  <If when={row().description}>{(description) => <Text class="text-muted-foreground">{description()}</Text>}</If>
                  <Text class="text-muted-foreground">{tr("Created", "创建于")} {formatTime(row().created_at)}</Text>
                </View>
              </NavigationRow>}
            </Each>
          </SettingsGroup>
        </PaneFrame>
      </If>
      <If when={draft()}>{(local) =>
        <PaneFrame role="page" testID="workspace-detail" label={tr("Workspace details", "工作区详情")} class={wide() ? "flex-1" : "w-full"}>
          <SettingsGroup title={detail() ? tr(`Workspace ${local().id}`, `工作区 ${local().id}`) : tr("Create workspace", "创建工作区")}>
            <If when={!wide()}>
              <SettingsButton label={tr("Back to workspaces", "返回工作区列表")} class="self-start" onPress={resetEditor} disabled={busy() || needsRefresh()} />
              <If when={blocked()}><SettingsButton label={tr("Refresh workspaces", "刷新工作区")} class="self-start" onPress={() => refresh(true, true)} disabled={busy()} /></If>
            </If>
            <If when={!detail()}>
              <Text>{tr("Workspace ID", "工作区 ID")}</Text>
              <SettingsInput accessibilityLabel={tr("Workspace ID", "工作区 ID")} value={local().id} disabled={busy() || blocked()}
                placeholder="e.g. design-team" onChange={({ value }) => update("id", value)} />
              <If when={creationIdOccupied()}><Text accessibilityLiveRegion="polite" class="text-destructive">{tr("This workspace ID is already in use. Choose another ID to save this draft.", "此工作区 ID 已被使用。请换一个 ID 保存草稿。")}</Text></If>
            </If>
            <Each of={fields} key={(field) => field}>{(field) => {
              const label = () => tr(fieldLabels[field()][0], fieldLabels[field()][1]);
              return <View class="gap-1">
                <Text>{label()}</Text>
                <SettingsInput accessibilityLabel={label()} value={local()[field()]}
                  disabled={busy() || blocked() || detail()?.is_archived === true} onChange={({ value }) => update(field(), value)} />
                <If when={conflict(field())}>
                  <Text class="text-muted-foreground">{tr("Current value:", "当前值：")} {draftOf(detail())[field()] || tr("Empty", "空")}</Text>
                  <SettingsRow>
                    <SettingsButton label={tr(`Use current value for ${label()}`, `采用当前值：${label()}`)} disabled={busy() || blocked()} onPress={() => resolve(field(), false)} />
                    <SettingsButton label={tr(`Keep draft for ${label()}`, `确认覆盖：${label()}`)} disabled={busy() || blocked()} onPress={() => resolve(field(), true)} />
                  </SettingsRow>
                </If>
              </View>;
            }}</Each>
            <If when={detail()}>{(row) => <>
              <Text>{row().is_archived ? tr("Archived", "已归档") : tr("Active", "使用中")} · {tr("Profile", "配置档案")} {row().profile}</Text>
              <Text class="text-muted-foreground">{tr("Created", "创建于")} {formatTime(row().created_at)}</Text>
              <Text class="text-muted-foreground">{tr("Last active", "最近活动")} {formatTime(row().last_active_at)}</Text>
            </>}</If>
            <SettingsRow>
              <If when={!detail()?.is_archived}>
                <SettingsButton label={tr("Save workspace", "保存工作区")} tone="primary" onPress={save}
                  disabled={busy() || blocked() || creationIdOccupied() || !local().id.trim() || fields.some(conflict)} />
              </If>
              <If when={detail()?.is_archived ? detail() : null}>{(row) =>
                <SettingsButton label={tr("Restore workspace", "恢复工作区")} disabled={busy() || blocked()} onPress={() => changeArchiveState(row())} />
              }</If>
              <If when={detail() && !detail()?.is_archived}>
                <SettingsButton label={tr("Archive workspace", "归档工作区")} tone="danger" disabled={busy() || blocked()} onPress={() => confirmArchive.set(true)} />
              </If>
              <If when={wide()}><SettingsButton label={tr("Close editor", "关闭编辑器")} disabled={busy() || needsRefresh()} onPress={resetEditor} /></If>
            </SettingsRow>
            <If when={confirmArchive() ? detail() : null}>{(row) => <View class="gap-2">
              <Text>{tr(`Archive ${row().name}?`, `归档 ${row().name}？`)}</Text>
              <SettingsRow>
                <SettingsButton label={tr("Confirm archive", "确认归档")} tone="danger" disabled={busy() || blocked()} onPress={() => changeArchiveState(row())} />
                <SettingsButton label={tr("Cancel archive", "取消归档")} disabled={busy()} onPress={() => confirmArchive.set(false)} />
              </SettingsRow>
            </View>}</If>
          </SettingsGroup>
        </PaneFrame>
      }</If>
    </View>
  </View>;
}
