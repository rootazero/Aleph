import { cleanup, Scroll, signal, Text, View } from "nsh";
import { PanelAction, PanelEmpty, PanelInput, PanelMeta, PanelSection, PanelStatus } from "../../ui";
import { RESOURCE_NOT_FOUND, RpcError, type PanelSdk } from "../../shell/sdk";
import { newIdempotencyKey } from "../chatIdempotency";
import type { Viewport } from "./Workbench";
import { CanvasEditor, type CanvasAttachment, type CanvasSendResult } from "./CanvasEditor";

type CanvasRow = {
  id: string;
  title: string;
  revision: number;
  shape_count: number;
};

export type CanvasTitleDraft = { row: CanvasRow | null; title: string };

export function CanvasLibrary(props: {
  draft(): CanvasTitleDraft | null;
  setDraft(value: CanvasTitleDraft | null): void;
  sdk: PanelSdk;
  onSelect(id: string | null): void;
  initial?: unknown;
  viewport?: Viewport | null;
  capture?(fn: () => Viewport): void;
  requestedCanvas?: string | null;
  canSend(): boolean;
  send(message: string, attachments: CanvasAttachment[]): Promise<CanvasSendResult>;
}) {
  const rows = signal<CanvasRow[]>([]);
  const opened = () => props.requestedCanvas ?? null;
  const editor = signal<CanvasTitleDraft | null>(null);
  const busy = signal(false);
  const loaded = signal(false);
  const notice = signal<string | null>(null);
  let mounted = true;
  const active = () => mounted && props.sdk.active();
  cleanup(() => { mounted = false; });

  const conflict = () => {
    const base = editor()?.row;
    if (!base || !loaded()) return null;
    return rows().find(row => row.id === base.id && row.revision !== base.revision) ?? null;
  };

  function setEditor(draft: CanvasTitleDraft | null) {
    editor.set(draft);
    props.setDraft(draft);
  }

  function denied(error: unknown) {
    return error instanceof RpcError && (error.code === RESOURCE_NOT_FOUND || error.code === -32008);
  }

  async function refresh(saved = false) {
    const draft = props.draft();
    loaded.set(false);
    try {
      const reply = await props.sdk.invoke("canvas.list") as { canvases?: CanvasRow[] } | null;
      if (!active() || props.draft() !== draft) return;
      if (!Array.isArray(reply?.canvases)) throw new Error("Invalid canvas list");
      rows.set(reply.canvases);
      loaded.set(true);
      if (!draft || opened()) return;
      if (draft.row && !reply.canvases.some(item => item.id === draft.row?.id)) {
        setEditor(null);
        return;
      }
      editor.set(draft);
    } catch (failure) {
      if (!active() || props.draft() !== draft) return;
      if (denied(failure)) {
        rows.set([]);
        setEditor(null);
      }
      notice.set(saved ? "The change was saved. Refresh to load the updated library." : "Could not load the Canvas library.");
    }
  }

  async function reload() {
    if (!active() || busy()) return;
    busy.set(true);
    notice.set(null);
    try {
      await refresh();
    } finally {
      if (active()) busy.set(false);
    }
  }

  function edit(row: CanvasRow | null, title = row?.title ?? "") {
    setEditor({ row, title });
    if (loaded()) notice.set(null);
  }

  async function save() {
    const draft = editor();
    const value = draft?.title.trim();
    if (!active() || busy() || !loaded() || conflict() || !draft || !value) return;
    busy.set(true);
    notice.set(null);
    // A pending create has no revision guard and must not be offered again on remount.
    if (!draft.row) props.setDraft(null);
    const current = () => active() && props.draft() === (draft.row ? draft : null);
    const idempotency_key = newIdempotencyKey();
    try {
      if (draft.row) {
        await props.sdk.invoke("canvas.apply", {
          canvas_id: draft.row.id,
          base_revision: draft.row.revision,
          ops: [{ op: "set_doc_meta", title: value }],
          idempotency_key,
        });
      } else {
        await props.sdk.invoke("canvas.create", { title: value, idempotency_key });
      }
      if (!current()) return;
      setEditor(null);
      await refresh(true);
    } catch (failure) {
      if (!current()) return;
      if (draft.row && failure instanceof RpcError && failure.code === -32031) {
        await refresh();
      } else {
        loaded.set(false);
        if (denied(failure)) rows.set([]);
        if (!draft.row || denied(failure)) setEditor(null);
        notice.set("The change could not be confirmed. Refresh the library before retrying.");
      }
    } finally {
      if (active()) busy.set(false);
    }
  }

  if (!opened()) void reload();

  return (
    <View class="min-h-0 min-w-0 flex-1">
      <If when={opened() !== null} else={<View class="flex-1 min-w-0 gap-2 p-4">
      <View class="flex-row flex-wrap items-center gap-2">
        <PanelAction disabled={busy() || (loaded() && !!editor())} onPress={() => void reload()} label="Refresh canvases" />
        <PanelAction disabled={busy() || !loaded() || !!editor()} onPress={() => edit(null)} label="New canvas" />
      </View>
      <If when={notice()}>{(text) => <PanelStatus message={text()} />}</If>
      <If when={editor()}>
        <PanelSection>
          <If when={conflict()}>{current => <View class="gap-2">
            <PanelStatus message={`Current title: ${current().title}`} />
            <Text>This canvas changed. Review its current title before saving your draft.</Text>
            <PanelAction disabled={busy()} onPress={() => edit(current(), editor()!.title)} label="Use current revision" />
          </View>}</If>
          <PanelInput accessibilityLabel="Canvas title" value={editor()?.title ?? ""} disabled={busy()}
            onChange={({ value }) => edit(editor()?.row ?? null, value)} />
          <View class="flex-row gap-2">
            <PanelAction disabled={busy() || !loaded() || !!conflict() || !editor()?.title.trim()} onPress={() => void save()} label="Save canvas title" />
            <PanelAction disabled={busy()} onPress={() => setEditor(null)} label="Cancel" />
          </View>
        </PanelSection>
      </If>
      <If when={loaded() && rows().length === 0}><PanelEmpty text="No canvases" /></If>
      <Scroll class="flex-1" scrollbar>
        <View class="gap-2">
          <Each of={rows()} key={(row) => row.id}>
            {(row) => (
              <PanelSection>
                <View class="flex-row flex-wrap items-center gap-2">
                <Text class="text-sm text-foreground">{row().title}</Text>
                <PanelMeta numeric>{`${row().shape_count} shapes`}</PanelMeta>
                <PanelAction accessibilityLabel={`Open canvas ${row().title}`} disabled={busy() || !!editor()}
                  onPress={() => props.onSelect(row().id)} label="Open" />
                <PanelAction accessibilityLabel={`Rename canvas ${row().title}`} disabled={busy() || !loaded() || !!editor()}
                  onPress={() => edit(row())} label="Rename" />
                </View>
              </PanelSection>
            )}
          </Each>
        </View>
      </Scroll>
    </View>}>
      <Each of={[opened()].filter((id): id is string => id !== null)}>
        {(id) => (
          <View class="min-h-0 min-w-0 flex-1 gap-2">
            <CanvasEditor canvasId={id()} initial={props.initial} viewport={props.viewport} capture={props.capture}
              sdk={props.sdk} canSend={props.canSend} send={props.send} close={() => props.onSelect(null)} />
          </View>
        )}
      </Each>
    </If>
    </View>
  );
}
