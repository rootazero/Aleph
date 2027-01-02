import { messageSignal, type Translator } from "../../i18n";
import { cleanup, Scroll, signal, Text, View } from "nsh";
import { controlSize, PanelAction, PanelEmpty, PanelInput, PanelMeta, PanelSection, PanelStatus } from "../../ui";
import { RESOURCE_NOT_FOUND, RpcError, type PanelSdk } from "../../shell/sdk";
import { newIdempotencyKey } from "../chatIdempotency";
import type { SelectionFeedback } from "./workspaceReferences";
import { cellInput } from "./SheetEditor";
import type { Viewport } from "./Workbench";
import { DesignReview, type ReviewRetry } from "./DesignReview";
import { CanvasEditor, type CanvasAttachment, type CanvasSendResult } from "./CanvasEditor";

type CanvasRow = {
  id: string;
  title: string;
  revision: number;
  shape_count: number;
};

export type CanvasTitleDraft = { row: CanvasRow | null; title: string };

export function CanvasLibrary(props: {
  t: Translator;
  setTitle?(read: () => string | undefined): void;
  draft(): CanvasTitleDraft | null;
  setDraft(value: CanvasTitleDraft | null): void;
  sdk: PanelSdk;
  onSelect(id: string | null): void;
  initial?: unknown;
  viewport?: Viewport | null;
  interact?(): void;
  capture?(fn: () => Viewport): void;
  feedbackSession?: string;
  feedback?(value: SelectionFeedback): void;
  returnDesign?(value: SelectionFeedback, current: () => boolean): Promise<boolean>;
  designSession?: string;
  designInstance?: string;
  requestedCanvas?: string | null;
  canSend(): boolean;
  send(message: string, attachments: CanvasAttachment[]): Promise<CanvasSendResult>;
}) {
  const session = props.designSession;
  const writable = () => !session || props.sdk.workspaceViews().some(view =>
    view.id === "design_draft" && view.status === "enabled" && (!view.room || view.room.sessionKey === session)
      && view.permissions?.includes("workbench.create"));
  const importing = signal(false);
  const linked = signal(new Set<string>());
  let instance: string | undefined;
  const rows = signal<CanvasRow[]>([]);
  const opened = () => props.requestedCanvas ?? null;
  const editor = signal<CanvasTitleDraft | null>(null);
  const busy = signal(false);
  const loaded = signal(false);
  const notice = messageSignal(props.t);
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
      if (session) {
        const directory = await props.sdk.invoke("workbench.list", { session, presentation: "design_draft" }) as {
          keys: { id: string }[]; session_instance: string;
        };
        if (!active() || props.draft() !== draft) return;
        instance = directory.session_instance;
        linked.set(new Set(directory.keys.map(key => key.id)));
      }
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
      notice.set(saved ? { key: "chat.panel.canvas_saved", args: undefined } : { key: "chat.panel.canvas_load_failed", args: undefined });
    }
  }

  async function reload() {
    if (!active() || busy()) return;
    busy.set(true);
    notice.set("");
    try {
      await refresh();
    } finally {
      if (active()) busy.set(false);
    }
  }

  function edit(row: CanvasRow | null, title = row?.title ?? "") {
    setEditor({ row, title });
    if (loaded()) notice.set("");
  }

  async function select(id: string) {
    if (!session || linked().has(id)) return props.onSelect(id);
    if (!active() || !writable() || !loaded() || !instance) return;
    busy.set(true);
    try {
      await props.sdk.invoke("workbench.create", { presentation: "design_draft", session, canvas_id: id, session_instance: instance });
      if (active()) props.onSelect(id);
    } catch {
      if (active()) {
        loaded.set(false);
        notice.set({ key: "chat.panel.canvas_link_unconfirmed", args: undefined });
      }
    } finally {
      if (active()) busy.set(false);
    }
  }

  async function save() {
    const draft = editor();
    const value = draft?.title.trim();
    if (!active() || busy() || !writable() || !loaded() || conflict() || !draft || !value) return;
    busy.set(true);
    notice.set("");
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
        const created = await props.sdk.invoke("canvas.create", { title: value, idempotency_key }) as { canvas: CanvasRow };
        if (session && current()) {
          setEditor(null);
          await select(created.canvas.id);
          return;
        }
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
        notice.set({ key: "chat.panel.canvas_unconfirmed", args: undefined });
      }
    } finally {
      if (active()) busy.set(false);
    }
  }

  const visibleRows = () => session ? rows().filter(row => linked().has(row.id) !== importing()) : rows();
  const viewport = signal<(() => Viewport) | null>(null);
  const composing = signal(false);
  const reviewing = signal(false);
  const reviewRetry: ReviewRetry = {};
  const eligible = () => {
    if (!session || session !== props.designSession || typeof props.designInstance !== "string" || !props.designInstance.trim() ||
        !opened() || !active() || !writable()) return false;
    const connection = props.sdk.connection();
    return connection.state === "connected" && connection.workspace_design_review_v1 === true;
  };
  const inReview = () => reviewing() && eligible();
  function designDenied(canvasId: string) {
    if (!active() || opened() !== canvasId) return;
    if (reviewRetry.pending?.canvasId === canvasId && reviewRetry.pending.instance === props.designInstance &&
        reviewRetry.pending.session === session) reviewRetry.pending = undefined;
    reviewing.set(false);
  }
  function compare() {
    if (!eligible() || busy() || composing()) return;
    props.interact?.();
    reviewing.set(true);
  }
  const saved: { instance?: string; selection?: string; note?: string } | undefined =
    session && props.viewport?.selection ? JSON.parse(props.viewport.selection) : undefined;
  const note = signal({ text: saved?.instance === props.designInstance ? saved?.note ?? "" : "",
    target: saved?.selection ? { shape: saved.selection, revision: String(props.viewport?.base_revision) } : undefined });
  type Picked = { shape: string; revision: string };
  const designShape = signal<(() => Picked | null) | null>(null);
  let clearDesign: (() => void) | undefined;
  function description() {
    const target = designShape()?.(), { target: noteTarget, text } = note();
    return !session || (target && target.shape === noteTarget?.shape && target.revision === noteTarget.revision) ? text : "";
  }
  const noteInput = cellInput(note().text, value => {
    note.set({ text: value, target: designShape()?.() ?? undefined });
    props.interact?.();
  }, composing.set);
  cleanup(() => noteInput.blur());
  function capture(read: () => Viewport) {
    viewport.set(read);
    props.capture?.(() => {
      const state = read();
      if (!session || !state.selection) return state;
      const selection = JSON.parse(state.selection), { target: noteTarget, text } = note();
      if (selection.selection === noteTarget?.shape && String(state.base_revision) === noteTarget?.revision) {
        state.selection = JSON.stringify({ ...selection, note: text });
      }
      return state;
    });
  }
  function selectedShape() {
    if (session) return designShape()?.() ?? null;
    const state = viewport()?.();
    if (!state?.selection || state.draft || state.base_revision === undefined) return null;
    const shape = JSON.parse(state.selection).selection;
    return typeof shape === "string" && shape ? { shape, revision: String(state.base_revision) } : null;
  }
  async function returnSelection() {
    const selected = selectedShape(), id = opened(), origin = session ?? props.feedbackSession, text = description().trim();
    if (!selected || !id || !origin || !text || busy() || composing()) return;
    busy.set(true);
    try {
      if (session) {
        const { shape, revision } = selected, originalNote = note();
        const current = () => {
          const pick = selectedShape();
          return active() && !composing() && id === opened() && pick?.shape === shape && pick.revision === revision && note() === originalNote;
        };
        const valid = await props.returnDesign?.({ ref: { key: { kind: "design_draft", session, id }, revision, selection: { shape_id: shape } },
          instance: props.designInstance, summary: props.t("workbench.panel.canvas_reference", { id, shape, revision }), note: text }, current);
        if (!valid && current()) {
          clearDesign?.();
          notice.set({ key: "workbench.panel.selection_unavailable", args: undefined });
        }
        return;
      }
      const { canvas } = await props.sdk.invoke("canvas.get", { canvas_id: id }) as {
        canvas: { id: string; revision: number; shapes: { id: string }[] } };
      if (!active() || origin !== props.feedbackSession || id !== opened()) return;
      const current = selectedShape();
      const { revision, shape } = selected;
      if (current?.shape !== shape || current.revision !== revision || text !== note().text.trim() || canvas.id !== id ||
          String(canvas.revision) !== revision || !canvas.shapes.some(item => item.id === shape)) {
        notice.set({ key: "workbench.panel.selection_unavailable", args: undefined });
        return;
      }
      props.feedback?.({ ref: { key: { kind: "canvas", session: origin, id }, revision, selection: { shape_id: shape } },
        summary: props.t("workbench.panel.canvas_reference", { id, shape, revision }), note: text });
    } catch {
      if (active()) notice.set({ key: "workbench.panel.selection_unavailable", args: undefined });
    } finally { if (active()) busy.set(false); }
  }
  if (!opened()) void reload();

  return (
    <View class="min-h-0 min-w-0 flex-1">
      <If when={opened() !== null} else={<View class="flex-1 min-w-0 gap-3 p-4">
      <View class="flex-row flex-wrap items-center gap-2">
        <If when={session && writable()}><PanelAction disabled={busy() || !!editor()} onPress={() => importing.set(!importing())}
          label={importing() ? props.t("chat.panel.canvas_session_designs") : props.t("chat.panel.canvas_link")} /></If>
        <PanelAction tone="quiet" disabled={busy() || (loaded() && !!editor())} onPress={() => void reload()} label={props.t("chat.panel.canvas_refresh")} />
        <PanelAction tone="primary" disabled={busy() || !loaded() || !writable() || !!editor()} onPress={() => edit(null)} label={session ? props.t("chat.panel.canvas_new_design") : props.t("chat.panel.canvas_new_canvas")} />
      </View>
      <If when={notice()}>{(text) => <PanelStatus message={text()} />}</If>
      <If when={editor()}>
        <PanelSection>
          <If when={conflict()}>{current => <View class="gap-2">
            <PanelStatus message={`Current title: ${current().title}`} />
            <Text>{props.t("chat.panel.canvas_changed")}</Text>
            <PanelAction disabled={busy()} onPress={() => edit(current(), editor()!.title)} label={props.t("chat.panel.canvas_use_current")} />
          </View>}</If>
          <PanelInput accessibilityLabel={props.t("chat.panel.canvas_title")} value={editor()?.title ?? ""} disabled={busy()}
            onChange={({ value }) => edit(editor()?.row ?? null, value)} />
          <View class="flex-row gap-2">
            <PanelAction disabled={busy() || !loaded() || !writable() || !!conflict() || !editor()?.title.trim()} onPress={() => void save()} label={props.t("chat.panel.canvas_save_title")} />
            <PanelAction disabled={busy()} onPress={() => setEditor(null)} label={props.t("common.cancel")} />
          </View>
        </PanelSection>
      </If>
      <If when={loaded() && !editor() && visibleRows().length === 0}><PanelEmpty text={props.t("chat.panel.canvas_empty")} /></If>
      <Scroll class="flex-1" scrollbar>
        <View class="gap-2">
          <Each of={visibleRows()} key={(row) => row.id}>
            {(row) => (
              <PanelSection>
                <View class="flex-row flex-wrap items-center gap-2">
                <Text class="text-sm text-foreground">{row().title}</Text>
                <PanelMeta numeric>{`${row().shape_count} shapes`}</PanelMeta>
                <PanelAction accessibilityLabel={props.t("chat.panel.canvas_open_title", { title: String(row().title) })} disabled={busy() || !loaded() || !!editor()}
                  onPress={() => void select(row().id)} label={session && !linked().has(row().id) ? props.t("chat.panel.canvas_link_session") : props.t("chat.panel.canvas_open")} />
                <If when={!session}><PanelAction accessibilityLabel={props.t("chat.panel.canvas_rename_title", { title: String(row().title) })} disabled={busy() || !loaded() || !!editor()}
                  onPress={() => edit(row())} label={props.t("chat.panel.canvas_rename")} /></If>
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
            <CanvasEditor t={props.t} setTitle={props.setTitle} intent={session ? "design" : "canvas"} designInstance={props.designInstance}
              readOnly={!writable()} canvasId={id()} initial={props.initial} viewport={props.viewport} interact={props.interact} capture={capture}
              reviewing={inReview()} designDenied={designDenied} compareDesigns={eligible() && !busy() ? compare : undefined}
              composingNote={composing()} designSelection={(read, clear) => { designShape.set(read); clearDesign = clear; }}
              sdk={props.sdk} canSend={props.canSend} send={props.send} close={() => props.onSelect(null)} />
            <If when={inReview()}>
              <DesignReview sdk={props.sdk} t={props.t} session={session!} instance={props.designInstance!} canvasId={id()}
                retry={reviewRetry} eligible={eligible} close={() => reviewing.set(false)} />
            </If>
            <If when={!inReview()}>
            <If when={notice()}>{text => <PanelStatus message={text()} />}</If>
            {/* Reserve the row so selecting a shape does not move the drawing under the pointer. */}
            <If when={session || (props.feedbackSession && selectedShape())}>
              <View class={session ? `flex-row items-center gap-2 ${controlSize()}` : "gap-2"}>
                <If when={selectedShape()}>
                  <PanelInput class={session ? "flex-1" : ""} accessibilityLabel={props.t("chat.panel.sheet_editor_selection_note")} placeholder={props.t("chat.panel.sheet_editor_selection_note")} value={description()}
                    onFocus={() => noteInput.focus(description())} onBlur={() => noteInput.blur()}
                    onCompositionChange={({ composing }) => noteInput.composition(composing)} onChange={({value}) => noteInput.change(value)} />
                  <PanelAction label={props.t("chat.panel.sheet_editor_return_selection_to_chat")} disabled={busy() || composing() || !description().trim()} onPress={() => void returnSelection()} />
                </If>
              </View>
            </If>
            </If>
          </View>
        )}
      </Each>
    </If>
    </View>
  );
}
