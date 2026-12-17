import { cleanup, Scroll, signal, Text, View } from "nsh";
import { PanelAction, PanelEmpty, PanelInput, PanelMeta, PanelSection, PanelStatus } from "../../ui";
import { RpcError, type PanelSdk } from "../../shell/sdk";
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

  async function refresh() {
    const reply = await props.sdk.invoke("canvas.list") as { canvases?: CanvasRow[] } | null;
    if (!active()) return;
    if (!Array.isArray(reply?.canvases)) throw new Error("Invalid canvas list");
    rows.set(reply.canvases);
    loaded.set(true);
    const draft = props.draft();
    if (!draft || opened()) return;
    const row = draft.row && reply.canvases.find(item => item.id === draft.row?.id);
    if (draft.row && !row) {
      props.setDraft(null);
      return;
    }
    editor.set(draft);
    if (row && row.revision !== draft.row?.revision) {
      notice.set("This canvas changed. Review the current title before renaming it.");
    }
  }

  async function reload() {
    if (!active() || busy()) return;
    busy.set(true);
    notice.set(null);
    try {
      await refresh();
    } catch {
      if (active()) notice.set("Could not load the Canvas library.");
    } finally {
      if (active()) busy.set(false);
    }
  }

  function edit(row: CanvasRow | null, title = row?.title ?? "") {
    const draft = { row, title };
    editor.set(draft);
    props.setDraft(draft);
    notice.set(null);
  }

  async function save() {
    const draft = editor();
    const value = draft?.title.trim();
    if (!active() || busy() || !draft || !value) return;
    busy.set(true);
    notice.set(null);
    props.setDraft(null);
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
    } catch (failure) {
      if (!active()) return;
      editor.set(null);
      loaded.set(false);
      if (failure instanceof RpcError && failure.code === -32031) {
        notice.set("This canvas changed. Refresh the library and open the current title to rename it.");
      } else {
        notice.set("The change could not be confirmed. Refresh the library before retrying.");
      }
      busy.set(false);
      return;
    }
    if (!active()) return;
    editor.set(null);
    try {
      await refresh();
    } catch {
      if (active()) {
        loaded.set(false);
        notice.set("The change was saved. Refresh to load the updated library.");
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
        <PanelAction disabled={busy() || !!editor()} onPress={() => void reload()} label="Refresh canvases" />
        <PanelAction disabled={busy() || !loaded() || !!editor()} onPress={() => edit(null)} label="New canvas" />
      </View>
      <If when={notice()}>{(text) => <PanelStatus message={text()} />}</If>
      <If when={editor()}>
        <PanelSection>
          <PanelInput accessibilityLabel="Canvas title" value={editor()?.title ?? ""} disabled={busy()}
            onChange={({ value }) => edit(editor()?.row ?? null, value)} />
          <View class="flex-row gap-2">
            <PanelAction disabled={busy() || !editor()?.title.trim()} onPress={() => void save()} label="Save canvas title" />
            <PanelAction disabled={busy()} onPress={() => { props.setDraft(null); editor.set(null); }} label="Cancel" />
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
