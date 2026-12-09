import { cleanup, effect, Scroll, signal, Text, View } from "nsh";
import { PanelAction, PanelEmpty, PanelInput, PanelMeta, PanelSection, PanelStatus } from "../../ui";
import { RpcError, type PanelSdk } from "../../shell/sdk";
import { newIdempotencyKey } from "../chatIdempotency";
import { CanvasEditor, type CanvasAttachment, type CanvasSendResult } from "./CanvasEditor";

type CanvasRow = {
  id: string;
  title: string;
  revision: number;
  shape_count: number;
};

export function CanvasLibrary(props: {
  sdk: PanelSdk;
  requestedCanvas?: string | null;
  canSend(): boolean;
  send(message: string, attachments: CanvasAttachment[]): Promise<CanvasSendResult>;
  onOpenInChat?: (canvasId: string) => void;
  hidden?: boolean;
}) {
  const rows = signal<CanvasRow[]>([]);
  const opened = signal<string | null>(props.requestedCanvas ?? null);
  effect(() => {
    const requested = props.requestedCanvas;
    if (requested) opened.set(requested);
  });
  const editor = signal<{ row: CanvasRow | null } | null>(null);
  const title = signal("");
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

  function edit(row: CanvasRow | null) {
    editor.set({ row });
    title.set(row?.title ?? "");
    notice.set(null);
  }

  async function save() {
    const draft = editor();
    const value = title().trim();
    if (!active() || busy() || !draft || !value) return;
    busy.set(true);
    notice.set(null);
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

  void reload();

  return (
    <View class={props.hidden ? "hidden" : "min-h-0 min-w-0 flex-1"}>
      <If when={opened() !== null} else={<View class="flex-1 min-w-0 gap-2 p-4">
      <View class="flex-row flex-wrap items-center gap-2">
        <PanelAction disabled={busy() || !!editor()} onPress={() => void reload()} label="Refresh canvases" />
        <PanelAction disabled={busy() || !loaded() || !!editor()} onPress={() => edit(null)} label="New canvas" />
      </View>
      <If when={notice()}>{(text) => <PanelStatus message={text()} />}</If>
      <If when={editor()}>
        <PanelSection>
          <PanelInput accessibilityLabel="Canvas title" value={title()} onChange={({ value }) => title.set(value)} />
          <View class="flex-row gap-2">
            <PanelAction disabled={busy() || !title().trim()} onPress={() => void save()} label="Save canvas title" />
            <PanelAction disabled={busy()} onPress={() => editor.set(null)} label="Cancel" />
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
                  onPress={() => opened.set(row().id)} label="Open" />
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
            <If when={props.onOpenInChat}>
              <PanelAction class="self-start" onPress={() => props.onOpenInChat?.(id())} label="Continue this canvas in Chat" />
            </If>
            <CanvasEditor canvasId={id()} sdk={props.sdk} canSend={props.canSend} send={props.send} close={() => {
              opened.set(null);
              void reload();
            }} />
          </View>
        )}
      </Each>
    </If>
    </View>
  );
}
