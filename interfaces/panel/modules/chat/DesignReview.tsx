import { CanvasModel, DesignReviewModel } from "aleph/panel";
import { Canvas, cleanup, Scroll, signal, Text, View } from "nsh";
import type { Translator } from "../../i18n";
import { PERMISSION_DENIED, RESOURCE_NOT_FOUND, RpcError, type PanelSdk } from "../../shell/sdk";
import { panelCard, PanelAction, PanelInput, PanelSection, PanelStatus } from "../../ui";
import { newIdempotencyKey } from "../chatIdempotency";
import { covers, isRevision } from "./workspaceReads";
import { readCanvasAsset, type AssetLimits } from "./canvasAsset";
import { DesignInteraction, hasReviewText, interactionDraft, sameInteraction, type InteractionDraft } from "./DesignInteraction";
import { CombinedOrigins, PrototypeControls, prototypeDrawing, reviewPreview, sameSource,
  type Composition, type Demo, type Drawing, type Interaction, type Source } from "./DesignPrototype";

const SUMMARY_SIZE = 24;
type Entry = { review_id: string; revision: string };
type Draft = Source & { title: string };
type Create = { review_id: string; request_id: string; sources: Source[] };
type Decision = "adopt" | "keep" | "discard";
type Annotation = { id: string; text: string; anchor: { kind: "element"; element_id: string } };
type Compose = { op: "compose" } & Composition;
type Change = Compose | { op: "configure"; source: Source; interaction: Interaction } | { op: "clear_interaction"; source: Source }
  | { op: "decide"; source: Source; decision: Decision } | { op: "annotate"; source: Source; annotation: Annotation };
type Apply = { review_id: string; request_id: string; base_revision: string; change: Change };
type Request = Create | Apply;
const isApply = (request: Request): request is Apply => "change" in request;
function wireRequest(request: Request) {
  if (!isApply(request) || request.change.op !== "compose") return request;
  // Retain the chosen interaction for readback and retries. Core resolves it from the source.
  const { op, appearance, layout, behavior } = request.change;
  return { ...request, change: { op, appearance, layout, behavior } };
}
export type ReviewRetry = { pending?: { session: string; instance: string; canvasId: string; generation: number; request: Request } };
type Option = { source: Source; interaction: Interaction | null; decision: Decision | null; annotations: { id: string; text: string; anchor: { kind: string; element_id?: string } }[] };
// Valid review IDs cannot contain the separator, including in element-specific keys.
const sourceKey = (id: string, source: Source) => `${id}:${JSON.stringify([source.canvas_id, source.revision])}`;
type Page = { options: Option[]; derived: Composition | null };
const revision = (value: string) => isRevision(value) && value !== "0" && covers("9223372036854775807", value);

export function DesignReview(props: {
  sdk: PanelSdk; t: Translator; session: string; instance: string; canvasId: string; retry: ReviewRetry; eligible(): boolean; close(): void;
}) {
  const { sdk, session, instance, canvasId } = props;

  const scope = { presentation: "design_review", session, session_instance: instance };
  const generation = sdk.workspaceGeneration();
  const drafts = signal<Draft[]>([]);
  const selected = signal<Draft[]>([]);
  const entries = signal<Entry[]>([]);
  const page = signal<Page | null>(null);
  const index = signal(0);
  const summary = signal(0);
  const preview = signal<Drawing | null>(null);
  const images = signal(new Map<string, string>());
  const unavailable = signal(false);
  const paint = new CanvasModel();
  const limits = paint.assetLimits() as AssetLimits;
  let model: DesignReviewModel | undefined;
  const version = signal("");
  const viewing = signal("");
  const composing = signal(false);
  const busy = signal(false);
  const failed = signal(false);
  const saved = props.retry.pending;
  const latest = signal("");
  const rejected = signal<"conflict" | "busy" | null>(null);
  const noteComposing = signal(false);
  const demo = signal<Demo | null>(null);
  const demoComposing = signal(false);
  const configuring = signal<InteractionDraft | null>(null);
  const composition = signal<Partial<Composition> | null>(null);
  const selecting = () => !!configuring() || !!composition();
  const editing = () => noteComposing() || demoComposing() || selecting();
  const element = signal("");
  let editorKey = "";
  const text = signal("");
  const selections = new Map<string, string>();
  const notes = new Map<string, { id: string; text: string }>();
  const pending = signal<Request | null>(saved?.generation === generation && saved.session === session &&
    saved.instance === instance && saved.canvasId === canvasId ? saved.request : null);
  let restore: Source | undefined;
  let expected: Source[] | undefined;
  let confirmed: Apply | undefined;
  let mounted = true, dirty = false;
  let target: Entry | undefined;
  const active = () => mounted && props.eligible() && sdk.workspaceGeneration() === generation &&
    props.session === session && props.instance === instance && props.canvasId === canvasId;
  function verifyActive() {
    if (!active()) throw new Error("Inactive design review");
  }
  function verify(ok: unknown) {
    verifyActive();
    if (!ok) throw new Error("Invalid design review");
  }
  async function call(method: string, params: Record<string, unknown> = {}) {
    verifyActive();
    const result = await sdk.invoke(method, params);
    verify(result);
    return result;
  }
  async function reviews() {
    const list = await call("workbench.list", scope) as { session_instance: string; reviews: Entry[] };
    verify(list.session_instance === instance && Array.isArray(list.reviews));
    const ids = new Set<string>();
    for (const row of list.reviews) {
      verify(typeof row.review_id === "string" && /^[A-Za-z0-9_-]{1,64}$/.test(row.review_id) &&
        revision(row.revision) && !ids.has(row.review_id));
      ids.add(row.review_id);
    }
    // Only a fully validated directory can retire drafts, including those off screen.
    for (const key of notes.keys()) if (!ids.has(key.split(":")[0])) notes.delete(key);
    for (const key of selections.keys()) if (!ids.has(key.split(":")[0])) selections.delete(key);
    if (target && !ids.has(target.review_id)) {
      target = restore = expected = confirmed = undefined;
      latest.set("");
      closeEditor();
      throw new Error("Missing design review");
    }
    return list.reviews;
  }
  async function directory() {
    const entries = await reviews();
    const links = await call("workbench.list", { session, presentation: "design_draft" }) as {
      session_instance: string; keys: { id: string; kind: string; session: string }[];
    };
    verify(links.session_instance === instance && Array.isArray(links.keys));
    const linked = new Set<string>();
    for (const key of links.keys) {
      verify(key.session === session && key.kind === "design_draft" && typeof key.id === "string" && key.id.trim() && !linked.has(key.id));
      linked.add(key.id);
    }
    verify(linked.has(canvasId));
    const { canvases } = await call("canvas.list") as { canvases: { id: string; revision: number; title: string }[] };
    verify(Array.isArray(canvases));
    const seen = new Set<string>(), choices: Draft[] = [];
    for (const row of canvases) {
      if (!linked.has(row.id)) continue;
      verify(!seen.has(row.id));
      seen.add(row.id);
      if (/^[A-Za-z0-9_-]{1,64}$/.test(row.id) && Number.isSafeInteger(row.revision) && row.revision > 0 && typeof row.title === "string") {
        choices.push({ canvas_id: row.id, revision: String(row.revision), title: row.title });
      }
    }
    return { choices, reviews: entries };
  }
  function closeEditor() {
    editorKey = "";
    element.set("");
    text.set("");
    noteComposing.set(false);
  }
  function clearPage(keepDemo = false) {
    model?.dispose();
    model = undefined;
    page.set(null);
    preview.set(null);
    const state = demo();
    if (!keepDemo) {
      demo.set(null);
      demoComposing.set(false);
    } else if (noteComposing() && !demoComposing() && state?.action === "filter" && state.query) {
      // Retain the editor and its anchor without carrying a completed filter into the next preview.
      demo.set({ ...state, query: "" });
    }
    images.set(new Map());
    unavailable.set(false);
  }
  async function read(entry: Entry, expected?: Source[]): Promise<Page | null> {
    model?.dispose();
    const reader = new DesignReviewModel();
    model = reader;
    const key = { session_instance: instance, review_id: entry.review_id, revision: entry.revision };
    let next = reader.begin(key, await call("workbench.get", { ...scope, ...key }));
    while (next !== true) {
      if (dirty) return null;
      verify(next && typeof next === "object");
      next = reader.accept(await call("workbench.get", { ...scope, ...next as object }));
    }
    const { sources, derived } = reader.review() as { sources: Option[]; derived: Composition | null };
    if (expected) verify(expected.length === sources.length && sources.every(({ source }, i) =>
      expected[i].canvas_id === source.canvas_id && expected[i].revision === source.revision));
    return { options: sources, derived };
  }
  async function loadImages(drawing: Drawing) {
    const source = drawing.source;
    if (!source) return;
    // Queries share a renderer, but a new source or review always replaces it.
    const current = () => active() && drawing.render === preview()?.render;
    const loaded = new Map<string, string>();
    for (const id of drawing.images) {
      if (!current()) return;
      try {
        const data = await readCanvasAsset(sdk, paint, limits, source.canvas_id, { kind: "image", id }, current);
        if (data && current()) loaded.set(id, data);
      } catch {
        if (current()) unavailable.set(true);
      }
    }
    if (loaded.size && current()) images.set(loaded);
  }
  const current = () => page()?.options[index()];
  const shapes = () => (composition() ? preview()?.candidates : preview()?.shapes) ?? [];
  const visibleNotes = () => current()?.annotations.filter(note => !preview()?.hidden(note.anchor.element_id ?? "")) ?? [];
  function chooseElement(id: string) {
    const drawing = preview();
    if (!target || !drawing?.source || !active()) return;
    const key = sourceKey(target.review_id, drawing.source);
    const selected = target.revision === latest() && drawing.elements.has(id) ? id : "";
    if (!selected) { closeEditor(); return; }
    if (editorKey === key + selected) return;
    closeEditor();
    editorKey = key + selected;
    selections.set(key, selected);
    element.set(selected);
    text.set(notes.get(editorKey)?.text ?? "");
  }
  function rememberNote(request: Apply) {
    const change = request.change;
    if (change.op !== "annotate") return;
    const key = sourceKey(request.review_id, change.source);
    selections.set(key, change.annotation.anchor.element_id);
    notes.set(key + change.annotation.anchor.element_id, { id: change.annotation.id, text: change.annotation.text });
  }
  function select(position: number) {
    const result = page(), option = result?.options[position];
    if (!active() || !model || !result || (!option && !(position === -1 && result.derived)) || (preview() && position === index())) return;
    try {
      const source = option?.source ?? null;
      const rule = option ? option.interaction : result.derived?.interaction;
      // Match the exact review, source (or combined origins) and validated interaction.
      const key = JSON.stringify([target?.review_id, target?.revision, source, option ? rule : result.derived]);
      const retained = preview() ? null : demo();
      if (retained && retained.key !== key) {
        demoComposing.set(false);
        closeEditor();
      }
      const state = retained?.key === key ? retained : rule ? { key, action: rule.action, query: "", expanded: false } : null;
      const drawing = prototypeDrawing(model, source, rule, state);
      demo.set(state);
      index.set(position);
      summary.set(0);
      images.set(new Map());
      unavailable.set(false);
      preview.set(drawing);
      if (target && source) chooseElement(selections.get(sourceKey(target.review_id, source)) ?? "");
      else closeEditor();
      void loadImages(drawing);
    } catch {
      composition.set(null);
      configuring.set(null);
      closeEditor();
      clearPage();
      failed.set(true);
    }
  }
  function demonstrate(query: string, expanded: boolean) {
    const state = demo();
    if (!active() || !state || noteComposing() || selecting()) return;
    // While detached only the live input may change. Never render against the old model.
    demo.set({ ...state, query, expanded });
    const drawing = preview();
    if (busy() || !drawing?.rule) return;
    const next = { ...drawing, ...drawing.render(query, expanded) };
    summary.set(0);
    preview.set(next);
    if (element() && !next.elements.has(element())) closeEditor();
  }
  function verifyChange(result: Page, request: Apply) {
    const { change } = request;
    if (change.op === "compose") {
      const derived = result.derived;
      const behavior = available(result, change.behavior);
      verify(available(result, change.appearance.source) && available(result, change.layout.source));
      verify(derived && behavior?.interaction && sameSource(derived.behavior, change.behavior) &&
        sameInteraction(derived.interaction, change.interaction) && sameInteraction(behavior.interaction, change.interaction) &&
        sameSource(derived.appearance.source, change.appearance.source) && derived.appearance.element_id === change.appearance.element_id &&
        sameSource(derived.layout.source, change.layout.source) && derived.layout.element_id === change.layout.element_id);
      return;
    }
    const position = result.options.findIndex(option => sameSource(option.source, change.source));
    const option = result.options[position];
    verify(option);
    if (change.op === "decide") verify(option.decision === change.decision);
    else if (change.op === "configure") verify(sameInteraction(option.interaction, change.interaction));
    else if (change.op === "clear_interaction") verify(option.interaction === null);
    else {
      const { id, text, anchor } = change.annotation;
      verify(option.annotations.some(note => note.id === id && note.text === text &&
        note.anchor.kind === "element" && note.anchor.element_id === anchor.element_id));
      notes.delete(sourceKey(request.review_id, change.source) + anchor.element_id);
    }
    index.set(position);
  }
  // Serialize notifications with writes. Discard a read interrupted by an invalidation.
  async function load(entry?: Entry, request?: Request, mode?: "background" | "latest" | "version") {
    const background = mode === "background";
    if (!active() || busy() || (!background && editing()) || (pending() && request !== pending())) return;
    const retry = !!pending();
    busy.set(true);
    failed.set(false);
    // Keep a composition receipt for revalidation until navigation or a new write.
    if (!entry || request || mode === "latest" || mode === "version" || entry.review_id !== target?.review_id || entry.revision !== target.revision) {
      confirmed = undefined;
    }
    target = entry;
    if (!entry) { restore = undefined; expected = undefined; }
    const follow = mode === "latest" || (!mode && !!rejected());
    rejected.set(null);
    const picks = background ? selected() : [];
    // Keep explicit history pinned. A live page follows revisions observed during a refresh.
    const followLatest = follow || !!confirmed || (request && isApply(request)) || (background && entry?.revision === latest());
    if (entry && current()) restore = current()?.source;
    let combined = !!entry && index() === -1;
    if (!background) {
      closeEditor();
      viewing.set("");
      composing.set(false);
      version.set("");
      index.set(0);
    }
    clearPage(background && editing());
    drafts.set([]);
    entries.set([]);
    selected.set([]);
    try {
      if (request) {
        props.retry.pending = { session, instance, canvasId, generation, request };
        pending.set(request);
        const apply = isApply(request);
        if (apply) { restore = request.change.op === "compose" ? undefined : request.change.source; rememberNote(request); }
        const receipt = await call(apply ? "workbench.apply" : "workbench.create", { ...scope, ...wireRequest(request) }) as Entry & { session_instance: string };
        const next = apply ? String(BigInt(request.base_revision) + 1n) : "1";
        verify(receipt.session_instance === instance && receipt.review_id === request.review_id && receipt.revision === next &&
          revision(receipt.revision) && Object.keys(receipt).length === 3);
        target = { review_id: request.review_id, revision: receipt.revision };
        latest.set(next);
        if (apply) confirmed = request;
        else expected = request.sources;
        props.retry.pending = undefined;
        pending.set(null);
      }
      do {
        const refresh = dirty || !request || !!confirmed;
        dirty = false;
        if (target) {
          const pinned = target;
          if (refresh) {
            const row = (await reviews()).find(row => row.review_id === pinned.review_id);
            if (!row || !covers(row.revision, pinned.revision)) throw new Error("Missing design review version");
            if (dirty) continue;
            latest.set(row.revision);
            if (selecting() && pinned.revision !== row.revision) {
              rejected.set("conflict");
              throw new Error("Review changed during editing");
            }
            if (followLatest && !confirmed) {
              if (demo() && pinned.revision !== row.revision) {
                closeEditor();
                clearPage();
              }
              target = row;
            }
          }
          const result = await read(target, expected);
          verifyActive();
          if (!result || dirty) continue;
          expected = undefined;
          if (confirmed) {
            verifyChange(result, confirmed);
            if (confirmed.change.op === "compose") {
              if (!background) combined = true;
            } else {
              combined = false;
              confirmed = undefined;
              if (target.revision !== latest()) {
                restore = result.options[index()]?.source;
                target = { ...target, revision: latest() };
                dirty = true;
                continue;
              }
            }
          }
          if (restore) {
            const source = restore;
            const position = result.options.findIndex(option => sameSource(option.source, source));
            index.set(Math.max(0, position));
            restore = undefined;
          }
          if (combined && result.derived) index.set(-1);
          else if (!result.options[index()]) index.set(0);
          const draft = configuring();
          if (draft) {
            const option = result.options[index()];
            verify(option && sameSource(option.source, draft.source) && sameInteraction(option.interaction, draft.original));
          }
          const picks = composition();
          if (picks) {
            for (const origin of [picks.appearance, picks.layout]) if (origin) {
              verify(available(result, origin.source) && reviewPreview(model!, origin.source).candidates.some(shape => shape.id === origin.element_id));
            }
            if (picks.behavior) verify(sameInteraction(available(result, picks.behavior)?.interaction, picks.interaction));
          }
          page.set(result);
          select(index());
          viewing.set(target.revision);
        } else {
          expected = undefined;
          const result = await directory();
          verifyActive();
          if (dirty) continue;
          selected.set(picks.flatMap(pick => result.choices.filter(row =>
            row.canvas_id === pick.canvas_id && row.revision === pick.revision)));
          drafts.set(result.choices);
          entries.set(result.reviews);
        }
      } while (dirty);
    } catch (error) {
      if (!active()) return;
      composition.set(null);
      configuring.set(null);
      closeEditor();
      clearPage();
      viewing.set("");
      composing.set(false);
      version.set("");
      index.set(0);
      // A rejected retry says nothing about the original request's outcome.
      if (!retry && pending() && error instanceof RpcError && error.code === -32099 &&
          (error.data as { outcome?: unknown } | undefined)?.outcome === "not_executed") {
        rejected.set("busy");
        props.retry.pending = undefined;
        pending.set(null);
      } else if (error instanceof RpcError && paint.revisionConflict(error.code) && pending() && request && isApply(request)) {
        target = { review_id: request.review_id, revision: request.base_revision };
        restore = request.change.op === "compose" ? undefined : request.change.source;
        rejected.set("conflict");
        props.retry.pending = undefined;
        pending.set(null);
      } else if (error instanceof RpcError && (error.code === PERMISSION_DENIED || error.code === RESOURCE_NOT_FOUND ||
          (pending() && error.code === -32602))) {
        props.retry.pending = undefined;
        pending.set(null);
        target = restore = expected = confirmed = undefined;
        if (error.code !== -32602) { notes.clear(); selections.clear(); }
      }
      failed.set(true);
    } finally {
      if (active()) busy.set(false);
    }
  }
  cleanup(sdk.on("workbench.changed", ({ topic, data }) => {
    const event = data as { kind?: string; session_key?: string; session_instance?: string };
    if (!active() || topic !== "workbench.changed" || event?.kind !== "design_review" ||
        event.session_key !== session || event.session_instance !== instance) return;
    if (busy()) dirty = true;
    else if (!pending() && !failed()) void load(target, undefined, "background");
  }));
  cleanup(() => { mounted = false; model?.dispose(); paint.dispose(); });
  if (pending()) failed.set(true);
  else void load();

  function draftLabel(row: Draft, index: number) {
    const order = selected().indexOf(row);
    const args = { number: String(index + 1), revision: row.revision, title: row.title.slice(0, 24) };
    return order < 0 ? props.t("chat.panel.review_draft", args)
      : props.t("chat.panel.review_selected_draft", { ...args, order: String(order + 1) });
  }
  function toggle(row: Draft) {
    if (!active() || busy() || !drafts().includes(row)) return;
    if (selected().includes(row)) selected.set(selected().filter(item => item !== row));
    else if (selected().length < 8) selected.set([...selected(), row]);
  }
  function create() {
    if (busy() || pending() || selected().length < 2 || selected().length > 8) return;
    const sources = selected().map(({ canvas_id, revision }) => ({ canvas_id, revision }));
    void load(undefined, { sources, review_id: newIdempotencyKey(), request_id: newIdempotencyKey() });
  }
  const writable = () => active() && !busy() && !!current() && target?.revision === latest();
  function available(result: Page, source: Source) {
    return result.options.find(option => sameSource(option.source, source) && option.decision !== "discard");
  }
  function chooseOrigin(role: "appearance" | "layout" | "behavior", id?: string) {
    const picks = composition(), option = current();
    if (!picks || !writable() || !option || option.decision === "discard") return;
    const { source, interaction } = option;
    if (role === "behavior") {
      if (interaction) composition.set({ ...picks, behavior: source, interaction });
    } else if (id && preview()?.candidates.some(shape => shape.id === id)) {
      composition.set({ ...picks, [role]: { source, element_id: id } });
    }
  }
  function saveComposition() {
    const picks = composition();
    if (!picks?.appearance || !picks.layout || !picks.behavior || !picks.interaction || !writable() || composing() || demoComposing() || noteComposing()) return;
    const { appearance, layout, behavior, interaction } = picks;
    composition.set(null);
    apply({ op: "compose", appearance, layout, behavior, interaction });
  }
  function apply(change: Change) {
    if (!target || !writable() || composing() || editing() || (change.op !== "compose" && !sameSource(current()!.source, change.source))) return;
    void load(target, { review_id: target.review_id, base_revision: target.revision, request_id: newIdempotencyKey(), change });
  }
  function configure() {
    const drawing = preview();
    if (writable() && drawing?.source && !editing() && !composing()) configuring.set(interactionDraft(drawing));
  }
  function saveInteraction(draft: InteractionDraft, rule: Interaction | null) {
    if (configuring() !== draft || !writable() || composing() || demoComposing() || noteComposing() ||
        !sameSource(current()!.source, draft.source) || (!rule && !draft.original)) return;
    configuring.set(null);
    apply(rule ? { op: "configure", source: draft.source, interaction: rule } : { op: "clear_interaction", source: draft.source });
  }
  function decide(decision: Decision) {
    const option = current();
    if (option) apply({ op: "decide", source: option.source, decision });
  }
  function annotate() {
    const option = current();
    if (!target || !option || !hasReviewText(text()) || !preview()?.elements.has(element())) return;
    const draft = notes.get(sourceKey(target.review_id, option.source) + element());
    if (!draft || draft.text !== text()) return;
    apply({ op: "annotate", source: option.source, annotation: { ...draft,
      anchor: { kind: "element", element_id: element() } } });
  }
  function editNote(value: string) {
    // The editor owns its exact draft while the source is being revalidated.
    if (!active() || !editorKey) return;
    text.set(value);
    notes.set(editorKey, { id: notes.get(editorKey)?.id ?? newIdempotencyKey(), text: value });
  }
  function failureMessage() {
    const request = pending();
    if (request) return props.t(isApply(request) ? "chat.panel.review_apply_unknown" : "chat.panel.review_unknown");
    return props.t(rejected() === "conflict" ? "chat.panel.review_conflict" : "chat.panel.review_error");
  }
  const decision = () => {
    switch (current()?.decision) {
      case "adopt": return props.t("chat.panel.review_adopt");
      case "keep": return props.t("chat.panel.review_keep");
      case "discard": return props.t("chat.panel.review_discard");
      default: return props.t("chat.panel.review_pending");
    }
  };
  return <View class="min-h-0 min-w-0 flex-1 gap-2 p-3">
    <View class="flex-row flex-wrap gap-2">
      <PanelAction label={props.t("chat.panel.review_back")} disabled={editing()} onPress={props.close} />
      <If when={page()}><PanelAction label={props.t("chat.panel.review_directory")} disabled={editing()} onPress={() => void load()} /></If>
    </View>
    <Scroll class="flex-1 min-h-0" scrollbar><View class="gap-3">
      <If when={busy()}><PanelStatus message={props.t("chat.panel.review_loading")} /></If>
      <If when={failed()}>
        <PanelStatus message={failureMessage()} />
        <PanelAction label={pending() ? props.t("chat.panel.review_retry") : props.t("workbench.panel.refresh")} onPress={() => void load(target, pending() ?? undefined)} />
        <If when={target && !pending()}><PanelAction label={props.t("chat.panel.review_directory")} disabled={editing()} onPress={() => void load()} /></If>
      </If>
      <If when={!busy() && !failed() && !page()}>
        <Text>{props.t("chat.panel.review_choose")}</Text>
        <Each of={drafts()}>{(row, i) => <View class="gap-1">
          <PanelAction disabled={selected().length === 8 && !selected().includes(row())} onPress={() => toggle(row())}
            label={draftLabel(row(), i())} />
          <If when={row().title.length > 24}><Text>{row().title}</Text></If>
        </View>}</Each>
        <PanelAction tone="primary" disabled={selected().length < 2} label={props.t("chat.panel.review_create")} onPress={create} />
        <Text>{props.t("chat.panel.review_history")}</Text>
        <Each of={entries()}>{(row, i) => <PanelAction onPress={() => void load(row())}
          label={props.t("chat.panel.review_open", { number: String(i() + 1), revision: row().revision })} />}</Each>
      </If>
      <If when={viewing()}><View class="gap-2">
        <Text>{props.t("chat.panel.review_viewing", { revision: viewing() })}</Text>
        <PanelInput accessibilityLabel={props.t("chat.panel.review_version")} value={version()} disabled={selecting()} onChange={({ value }) => version.set(value)}
          onCompositionChange={({ composing: active }) => composing.set(active)} onBlur={() => composing.set(false)} />
        <PanelAction label={props.t("chat.panel.review_read")} disabled={busy() || composing() || editing() || !revision(version())}
          onPress={() => { if (target && !composing() && revision(version())) void load({ ...target, revision: version() }, undefined, "version"); }} />
        <If when={page() && target?.revision !== latest()}>
          <PanelAction label={props.t("chat.panel.review_latest")} disabled={composing() || editing()} onPress={() => void load(target, undefined, "latest")} />
        </If>
      </View></If>
      <If when={page()}>{result => <View class="gap-2">
        <View class="flex-row flex-wrap gap-2">
          <Each of={result().options}>{(_, i) => <PanelAction tone={i() === index() ? "primary" : "neutral"}
            disabled={editing() && !composition()} label={props.t("chat.panel.review_option", { number: String(i() + 1) })} onPress={() => { if (!editing() || composition()) select(i()); }} />}</Each>
          <If when={result().derived}><PanelAction label={props.t("chat.panel.review_combined")} tone={index() === -1 ? "primary" : "neutral"}
            disabled={editing()} onPress={() => { if (!editing()) select(-1); }} /></If>
        </View>
      </View>}</If>
      <If when={preview() || demo()}><PanelSection>
        <If when={preview()}>{option => <View class="gap-2">
          <If when={option().source}>{source => <View class="gap-1">
            <Text>{props.t("chat.panel.review_option_version", { revision: source().revision, title: option().title ?? "" })}</Text>
            <Text>{decision()}</Text>
          </View>}</If>
          <If when={option().source ? null : page()?.derived}>{derived =>
            <CombinedOrigins readonly t={props.t} options={page()!.options} composition={derived()} />}</If>
          <If when={writable() && !selecting()}><View class="flex-row flex-wrap gap-2">
            <PanelAction label={props.t("chat.panel.review_compose")} disabled={editing() || composing()}
              onPress={() => { if (writable() && !editing() && !composing()) { summary.set(0); composition.set({}); } }} />
            <PanelAction label={props.t("chat.panel.review_configure")} disabled={editing() || composing()} onPress={configure} />
            <PanelAction label={props.t("chat.panel.review_do_adopt")} disabled={editing() || composing()} onPress={() => decide("adopt")} />
            <PanelAction label={props.t("chat.panel.review_do_keep")} disabled={editing() || composing()} onPress={() => decide("keep")} />
            <PanelAction label={props.t("chat.panel.review_do_discard")} disabled={editing() || composing()} onPress={() => decide("discard")} />
          </View></If>
        </View>}</If>
        <If when={writable() && preview() ? configuring() : null}>{draft =>
          <DesignInteraction t={props.t} drawing={preview()!} draft={draft()} disabled={composing() || noteComposing() || demoComposing()}
            cancel={() => configuring.set(null)} save={rule => saveInteraction(draft(), rule)} />}</If>
        <If when={writable() ? composition() : null}>{picks => <View class="gap-2">
          <Text>{props.t("chat.panel.review_compose_help")}</Text>
          <Text>{props.t("chat.panel.review_canvas", { id: current()!.source.canvas_id, revision: current()!.source.revision })}</Text>
          <CombinedOrigins t={props.t} options={page()!.options} composition={picks()} />
          <If when={current()?.interaction && current()?.decision !== "discard"}>
            <PanelAction label={props.t("chat.panel.review_use_behavior")} onPress={() => chooseOrigin("behavior")} />
          </If>
          <PanelAction tone="primary" label={props.t("chat.panel.review_save_composition")}
            disabled={!picks().appearance || !picks().layout || !picks().behavior} onPress={saveComposition} />
          <PanelAction label={props.t("chat.panel.review_cancel_composition")} onPress={() => { composition.set(null); summary.set(0); }} />
        </View>}</If>
        <Each of={demo() ? [demo()!] : []} key={state => state.key}>{state =>
          <PrototypeControls t={props.t} demo={state()} drawing={preview()} disabled={noteComposing() || selecting()}
            update={demonstrate} composition={active => demoComposing.set(active)} />}</Each>
        <If when={preview()}>{option => <View class="gap-2">
          <Canvas class={`${panelCard("inset")} h-56 overflow-hidden`} accessibilityLabel={props.t("chat.panel.review_preview")}
            draw={(cx, size) => option().draw(cx, size, paint, images(), props.t("chat.panel.canvas_html_frame"))} />
          <If when={unavailable()}><PanelStatus message={props.t("chat.panel.canvas_original_missing")} /></If>
          <If when={option().rule}><Text>{props.t("chat.panel.review_shapes")}</Text></If>
          <If when={!shapes().length}><Text>{props.t("chat.panel.review_empty")}</Text></If>
          <If when={shapes().length > SUMMARY_SIZE}><View class="flex-row flex-wrap gap-2">
            <PanelAction label={props.t("chat.panel.review_previous_shapes")} disabled={!summary()}
              onPress={() => summary.set(Math.max(0, summary() - SUMMARY_SIZE))} />
            <Text>{`${summary() + 1}–${Math.min(summary() + SUMMARY_SIZE, shapes().length)} / ${shapes().length}`}</Text>
            <PanelAction label={props.t("chat.panel.review_next_shapes")} disabled={summary() + SUMMARY_SIZE >= shapes().length}
              onPress={() => summary.set(summary() + SUMMARY_SIZE)} />
          </View></If>
          <Each of={shapes().slice(summary(), summary() + SUMMARY_SIZE)}>{(shape, i) =>
            <View class="gap-1">
            <If when={option().visible.has(shape().id)}><Text>{props.t("chat.panel.review_result", { id: shape().id })}</Text></If>
            <Text>{shape().text || shape().title || shape().label ||
              `#${summary() + i() + 1} · (${shape().x}, ${shape().y}) · ${shape().w} × ${shape().h}`}</Text>
            <If when={!writable() && option().elements.has(shape().id)}>
              <Text>{props.t("chat.panel.review_element", { id: shape().id })}</Text>
            </If>
            <If when={composition() && current()?.decision !== "discard"}>
              <If when={option().hidden(shape().id)}><Text>{props.t("chat.panel.review_rule_hidden")}</Text></If>
              <View class="flex-row flex-wrap gap-2">
                <PanelAction label={props.t("chat.panel.review_use_appearance", { id: shape().id })} onPress={() => chooseOrigin("appearance", shape().id)} />
                <PanelAction label={props.t("chat.panel.review_use_layout", { id: shape().id })} onPress={() => chooseOrigin("layout", shape().id)} />
              </View>
            </If>
            <If when={writable() && !composition() && option().elements.has(shape().id)}>
              <PanelAction label={props.t("chat.panel.review_annotate", { id: shape().id })} disabled={editing()}
                onPress={() => { if (!editing()) chooseElement(shape().id); }} />
            </If></View>}</Each>
          <If when={current()}><Text>{props.t("chat.panel.review_notes")}</Text></If>
          <Each of={visibleNotes()}>{note => <View class="gap-1">
            <If when={note().anchor.element_id && option().elements.has(note().anchor.element_id!)}>
              <Text>{props.t("chat.panel.review_element", { id: note().anchor.element_id! })}</Text>
            </If>
            <Text>{note().text}</Text></View>}</Each>
        </View>}</If>
      </PanelSection></If>
      <If when={element()}><View class="gap-1">
        <If when={preview()}><Text>{props.t("chat.panel.review_element", { id: element() })}</Text></If>
        <PanelInput accessibilityLabel={props.t("chat.panel.review_annotation")} value={text()} disabled={selecting()}
          onChange={({ value }) => editNote(value)} onCompositionChange={({ composing }) => noteComposing.set(composing)}
          onBlur={() => noteComposing.set(false)} />
        <PanelAction label={props.t("chat.panel.review_add_annotation")}
          disabled={!writable() || editing() || composing() || !hasReviewText(text())} onPress={annotate} />
      </View></If>
    </View></Scroll>
  </View>;
}
