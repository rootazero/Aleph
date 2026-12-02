import { cleanup, signal, Text, View } from "nsh";
import { Button, Input } from "nsh/base";
import { PanelModel } from "aleph/panel";
import { newIdempotencyKey } from "../modules/chatIdempotency";
import { HOST_UNAVAILABLE, RpcError, type PanelSdk } from "./sdk";

type Row = { id: string; name: string; description: string | null; created_at: string; is_archived: boolean };
type Detail = Row & { icon: string | null; profile: string; last_active_at: string };
type Draft = { id: string; name: string; description: string; icon: string };

function draftOf(detail: Detail | null): Draft {
  return {
    id: detail?.id ?? "",
    name: detail?.name ?? "",
    description: detail?.description ?? "",
    icon: detail?.icon ?? "",
  };
}

export function GatewayWorkspaces({ sdk }: { sdk: PanelSdk }) {
  const rows = signal<Row[] | null>(null);
  const includeArchived = signal(false);
  const editor = signal<Draft | null>(null);
  const detail = signal<Detail | null>(null);
  const busy = signal(false);
  const error = signal<string | null>(null);
  const confirmArchive = signal(false);
  const needsRefresh = signal(false);
  let disposed = false;
  cleanup(() => { disposed = true; });

  async function readRoster() {
    const params = PanelModel.workspaceListParams(includeArchived()) as Record<string, unknown>;
    const roster = PanelModel.workspaceRows(await sdk.invoke("workspace.list", params)) as Row[] | null;
    if (!roster) throw new Error("Gateway returned an unreadable workspace list.");
    if (!disposed) rows.set(roster);
  }

  async function readDetail(id: string) {
    const params = PanelModel.workspaceRef(id) as Record<string, unknown>;
    const result = PanelModel.workspaceDetail(await sdk.invoke("workspace.get", params)) as Detail | null;
    if (!result || result.id !== id) throw new Error("Gateway returned an unreadable workspace.");
    if (!disposed) {
      detail.set(result);
      editor.set(draftOf(result));
    }
  }

  async function run(operation: () => Promise<void>) {
    if (busy() || disposed) return;
    busy.set(true);
    error.set(null);
    try {
      await operation();
    } catch (failure) {
      if (!disposed) error.set(failure instanceof Error ? failure.message : String(failure));
    } finally {
      if (!disposed) busy.set(false);
    }
  }

  function resetEditor() {
    confirmArchive.set(false);
    detail.set(null);
    editor.set(null);
  }

  function refresh() {
    void run(async () => {
      await readRoster();
      if (disposed) return;
      if (needsRefresh()) resetEditor();
      needsRefresh.set(false);
    });
  }

  function open(id: string) {
    void run(async () => {
      resetEditor();
      await readDetail(id);
    });
  }

  function update(field: keyof Draft, value: string) {
    const current = editor();
    if (current) editor.set({ ...current, [field]: value });
  }

  async function write(method: string, params: unknown) {
    try {
      if (!params || typeof params !== "object") throw new Error("Could not prepare workspace settings.");
      await sdk.invoke(method, { ...params, idempotency_key: newIdempotencyKey() });
    } catch (failure) {
      if (!disposed && (!(failure instanceof RpcError) || failure.code === HOST_UNAVAILABLE)) {
        needsRefresh.set(true);
        throw new Error("Workspace change may have reached the Gateway. Refresh to check the saved state.");
      }
      throw failure;
    }
    // Once Core acknowledges a change, any failed readback requires refresh.
    if (!disposed) needsRefresh.set(true);
  }

  function save() {
    const draft = editor();
    const current = detail();
    if (!draft || !draft.id.trim() || current?.is_archived || needsRefresh()) return;
    const after = { ...draft, id: draft.id.trim(), name: draft.name.trim() || draft.id.trim() };
    const original = draftOf(current);
    const changed = (field: "name" | "description" | "icon") => after[field] === original[field] ? null : after[field];
    if (current && ![changed("name"), changed("description"), changed("icon")].some((value) => value !== null)) return;
    void run(async () => {
      if (current) {
        await write("workspace.update", PanelModel.workspaceUpdateParams(current.id, changed("name"), changed("description"), changed("icon")));
      } else {
        await write("workspace.create", PanelModel.workspaceCreateParams(after.id, after.name, after.description || null, after.icon || null));
      }
      if (disposed) return;
      await readRoster();
      if (disposed) return;
      await readDetail(after.id);
      if (!disposed) needsRefresh.set(false);
    });
  }

  function changeArchiveState(current: Detail) {
    if (needsRefresh() || (!current.is_archived && !confirmArchive())) return;
    void run(async () => {
      await write(current.is_archived ? "workspace.unarchive" : "workspace.archive", PanelModel.workspaceRef(current.id));
      if (disposed) return;
      resetEditor();
      await readRoster();
      if (disposed) return;
      await readDetail(current.id);
      if (!disposed) needsRefresh.set(false);
    });
  }

  refresh();
  return (
    <View class="gap-3">
      <Text class="text-lg text-foreground">Workspaces</Text>
      <View class="flex-row flex-wrap gap-2">
        <Button disabled={busy()} onPress={refresh}><Text>Refresh workspaces</Text></Button>
        <Button disabled={busy() || needsRefresh()} onPress={() => {
          includeArchived.set(!includeArchived()); rows.set(null); refresh();
        }}><Text>{includeArchived() ? "Hide archived workspaces" : "Show archived workspaces"}</Text></Button>
        <Button disabled={busy() || needsRefresh() || rows() === null} onPress={() => { resetEditor(); editor.set(draftOf(null)); }}>
          <Text>New workspace</Text>
        </Button>
      </View>
      <If when={error()}>{(message) => <Text class="text-destructive">{message()}</Text>}</If>
      <If when={busy()}><Text class="text-muted-foreground">Loading workspaces…</Text></If>
      <If when={rows()?.length === 0 && !busy()}><Text class="text-muted-foreground">No workspaces.</Text></If>
      <Each of={rows() ?? []} key={(row) => row.id}>
        {(row) => (
          <Button disabled={busy() || needsRefresh()} accessibilityLabel={`Open workspace ${row().id}`} onPress={() => open(row().id)}>
            <View class="gap-1">
              <Text>{row().name} ({row().id}){row().is_archived ? " · Archived" : ""}</Text>
              <If when={row().description}>{(description) => <Text>{description()}</Text>}</If>
              <Text class="text-muted-foreground">Created {new Date(row().created_at).toLocaleString()}</Text>
            </View>
          </Button>
        )}
      </Each>
      <If when={editor()}>
        {(draft) => (
          <View class="gap-2">
            <Text class="text-foreground">{detail() ? `Workspace ${detail()?.id}` : "Create workspace"}</Text>
            <If when={!detail()}>
              <Input accessibilityLabel="Workspace ID" value={draft().id} disabled={busy()} onChange={({ value }) => update("id", value)} />
            </If>
            <Input accessibilityLabel="Workspace name" value={draft().name} disabled={busy() || needsRefresh() || detail()?.is_archived === true} onChange={({ value }) => update("name", value)} />
            <Input accessibilityLabel="Workspace description" value={draft().description} disabled={busy() || needsRefresh() || detail()?.is_archived === true} onChange={({ value }) => update("description", value)} />
            <Input accessibilityLabel="Workspace icon" value={draft().icon} disabled={busy() || needsRefresh() || detail()?.is_archived === true} onChange={({ value }) => update("icon", value)} />
            <If when={detail()}>{(row) => <>
              <Text>{row().is_archived ? "Archived" : "Active"} · Profile {row().profile}</Text>
              <Text class="text-muted-foreground">Last active {new Date(row().last_active_at).toLocaleString()}</Text>
            </>}</If>
            <View class="flex-row flex-wrap gap-2">
              <If when={!detail()?.is_archived}>
                <Button disabled={busy() || needsRefresh() || !draft().id.trim()} onPress={save}><Text>Save workspace</Text></Button>
              </If>
              <If when={detail()}>{(row) => row().is_archived
                ? <Button disabled={busy() || needsRefresh()} onPress={() => changeArchiveState(row())}><Text>Restore workspace</Text></Button>
                : <Button disabled={busy() || needsRefresh()} onPress={() => confirmArchive.set(true)}><Text>Archive workspace</Text></Button>
              }</If>
              <Button disabled={busy()} onPress={resetEditor}><Text>Close editor</Text></Button>
            </View>
            <If when={confirmArchive() ? detail() : null}>{(row) => (
              <View class="gap-2">
                <Text>Archive {row().name}?</Text>
                <View class="flex-row flex-wrap gap-2">
                  <Button disabled={busy() || needsRefresh()} onPress={() => changeArchiveState(row())}><Text>Confirm archive</Text></Button>
                  <Button disabled={busy()} onPress={() => confirmArchive.set(false)}><Text>Cancel archive</Text></Button>
                </View>
              </View>
            )}</If>
          </View>
        )}
      </If>
    </View>
  );
}
