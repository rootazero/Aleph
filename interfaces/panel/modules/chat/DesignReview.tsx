import { CanvasModel, DesignReviewModel } from "aleph/panel";
import { Canvas, cleanup, Scroll, signal, Text, View } from "nsh";
import type { Translator } from "../../i18n";
import { PERMISSION_DENIED, RESOURCE_NOT_FOUND, RpcError, type PanelSdk } from "../../shell/sdk";
import { PanelAction, PanelInput, PanelSection, PanelStatus } from "../../ui";
import { newIdempotencyKey } from "../chatIdempotency";
import { covers, isRevision } from "./workspaceReads";
import { readCanvasAsset, type AssetLimits } from "./canvasAsset";
import type { DrawingShape } from "./canvasDrawing";
import { preparePreview } from "./designReviewDrawing";

const SUMMARY_SIZE = 24;
type Entry = { review_id: string; revision: string };
type Source = { canvas_id: string; revision: string };
type Draft = Source & { title: string };
type Create = { review_id: string; request_id: string; sources: Source[] };
export type ReviewRetry = { pending?: { session: string; instance: string; canvasId: string; request: Create } };
type Option = { source: Source; decision: "adopt" | "keep" | "discard" | null; annotations: { text: string }[] };
type Preview = { source: Source; title: string; shapes: DrawingShape[] };
type Drawing = Preview & ReturnType<typeof preparePreview>;
type Page = { options: Option[] };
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
  const viewing = signal(false);
  const composing = signal(false);
  const busy = signal(false);
  const failed = signal(false);
  const saved = props.retry.pending;
  const pending = signal<Create | null>(saved?.session === session && saved.instance === instance && saved.canvasId === canvasId ? saved.request : null);
  let expected: Source[] | undefined;
  let mounted = true, dirty = false;
  let target: Entry | undefined;
  const active = () => mounted && props.eligible() && sdk.workspaceGeneration() === generation &&
    props.session === session && props.instance === instance && props.canvasId === canvasId;
  function verify(ok: unknown = true) {
    if (!ok || !active()) throw new Error("Invalid design review");
  }
  async function call(method: string, params: Record<string, unknown> = {}) {
    verify();
    const result = await sdk.invoke(method, params);
    verify(result);
    return result;
  }
  async function directory() {
    const list = await call("workbench.list", scope) as { session_instance: string; reviews: Entry[] };
    verify(list.session_instance === instance && Array.isArray(list.reviews));
    const ids = new Set<string>();
    for (const row of list.reviews) {
      verify(typeof row.review_id === "string" && /^[A-Za-z0-9_-]{1,64}$/.test(row.review_id) &&
        revision(row.revision) && !ids.has(row.review_id));
      ids.add(row.review_id);
    }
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
    return { choices, reviews: list.reviews };
  }
  function clearPage() {
    model?.dispose();
    model = undefined;
    page.set(null);
    preview.set(null);
    images.set(new Map());
    unavailable.set(false);
  }
  async function read(entry: Entry, expected?: Source[]): Promise<Page> {
    model?.dispose();
    const reader = new DesignReviewModel();
    model = reader;
    const key = { session_instance: instance, review_id: entry.review_id, revision: entry.revision };
    let next = reader.begin(key, await call("workbench.get", { ...scope, ...key }));
    while (next !== true) {
      verify(next && typeof next === "object");
      next = reader.accept(await call("workbench.get", { ...scope, ...next as object }));
    }
    const { sources } = reader.review() as { sources: Option[] };
    if (expected) verify(expected.length === sources.length && sources.every(({ source }, i) =>
      expected[i].canvas_id === source.canvas_id && expected[i].revision === source.revision));
    return { options: sources };
  }
  async function loadImages(drawing: Drawing) {
    const current = () => active() && drawing === preview();
    const loaded = new Map<string, string>();
    for (const id of drawing.images) {
      if (!current()) return;
      try {
        const data = await readCanvasAsset(sdk, paint, limits, drawing.source.canvas_id, { kind: "image", id }, current);
        if (data && current()) loaded.set(id, data);
      } catch {
        if (current()) unavailable.set(true);
      }
    }
    if (loaded.size && current()) images.set(loaded);
  }
  function select(position: number) {
    const source = page()?.options[position]?.source;
    if (!active() || !model || !source || (preview() && position === index())) return;
    try {
      const value = model.preview(source) as Preview;
      verify(value?.source.canvas_id === source.canvas_id && value.source.revision === source.revision);
      const drawing = { ...value, ...preparePreview(value.shapes) };
      index.set(position);
      summary.set(0);
      images.set(new Map());
      unavailable.set(false);
      preview.set(drawing);
      void loadImages(drawing);
    } catch {
      clearPage();
      failed.set(true);
    }
  }
  // Serialize notifications with writes. Discard a read interrupted by an invalidation.
  async function load(entry?: Entry, create?: Create, background = false) {
    if (!active() || busy()) return;
    busy.set(true);
    failed.set(false);
    target = entry;
    const picks = background ? selected() : [];
    if (!background) {
      viewing.set(false);
      composing.set(false);
      version.set("");
      index.set(0);
    }
    clearPage();
    drafts.set([]);
    entries.set([]);
    selected.set([]);
    try {
      if (create) {
        props.retry.pending = { session, instance, canvasId, request: create };
        pending.set(create);
        const receipt = await call("workbench.create", { ...scope, ...create }) as Entry & { session_instance: string };
        verify(receipt.session_instance === instance && receipt.review_id === create.review_id && receipt.revision === "1" &&
          Object.keys(receipt).length === 3);
        target = { review_id: create.review_id, revision: receipt.revision };
        expected = create.sources;
        props.retry.pending = undefined;
        pending.set(null);
      }
      do {
        dirty = false;
        if (target) {
          const result = await read(target, expected);
          verify();
          if (dirty) continue;
          expected = undefined;
          if (!result.options[index()]) index.set(0);
          page.set(result);
          select(index());
          viewing.set(true);
        } else {
          expected = undefined;
          const result = await directory();
          verify();
          if (dirty) continue;
          selected.set(picks.flatMap(pick => result.choices.filter(row =>
            row.canvas_id === pick.canvas_id && row.revision === pick.revision)));
          drafts.set(result.choices);
          entries.set(result.reviews);
        }
      } while (dirty);
    } catch (error) {
      if (!active()) return;
      clearPage();
      viewing.set(false);
      composing.set(false);
      version.set("");
      index.set(0);
      if (error instanceof RpcError && (error.code === PERMISSION_DENIED || error.code === RESOURCE_NOT_FOUND ||
          (pending() && error.code === -32602))) {
        props.retry.pending = undefined;
        pending.set(null);
        target = expected = undefined;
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
    else if (!pending()) void load(target, undefined, true);
  }));
  cleanup(() => { mounted = false; model?.dispose(); paint.dispose(); });
  if (pending()) failed.set(true);
  else void load();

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
  const current = () => page()?.options[index()];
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
      <PanelAction label={props.t("chat.panel.review_back")} onPress={props.close} />
      <If when={page()}><PanelAction label={props.t("chat.panel.review_directory")} onPress={() => void load()} /></If>
    </View>
    <Scroll class="flex-1 min-h-0" scrollbar><View class="gap-3">
      <If when={busy()}><PanelStatus message={props.t("chat.panel.review_loading")} /></If>
      <If when={failed()}>
        <PanelStatus message={pending() ? props.t("chat.panel.review_unknown") : props.t("chat.panel.review_error")} />
        <PanelAction label={pending() ? props.t("chat.panel.review_retry") : props.t("workbench.panel.refresh")} onPress={() => void load(target, pending() ?? undefined)} />
        <If when={target && !pending()}><PanelAction label={props.t("chat.panel.review_directory")} onPress={() => void load()} /></If>
      </If>
      <If when={!busy() && !failed() && !page()}>
        <Text>{props.t("chat.panel.review_choose")}</Text>
        <Each of={drafts()}>{(row, i) => <View class="gap-1">
          <PanelAction disabled={selected().length === 8 && !selected().includes(row())} onPress={() => toggle(row())}
            label={`${selected().includes(row()) ? `✓ ${selected().indexOf(row()) + 1} · ` : ""}#${i() + 1} · v${row().revision} · ${row().title.slice(0, 24)}`} />
          <If when={row().title.length > 24}><Text>{row().title}</Text></If>
        </View>}</Each>
        <PanelAction tone="primary" disabled={selected().length < 2} label={props.t("chat.panel.review_create")} onPress={create} />
        <Text>{props.t("chat.panel.review_history")}</Text>
        <Each of={entries()}>{(row, i) => <PanelAction onPress={() => void load(row())}
          label={props.t("chat.panel.review_open", { number: String(i() + 1), revision: row().revision })} />}</Each>
      </If>
      <If when={viewing()}><View class="gap-2">
        <Text>{`${props.t("chat.panel.review_version")} · v${target?.revision}`}</Text>
        <PanelInput accessibilityLabel={props.t("chat.panel.review_version")} value={version()} onChange={({ value }) => version.set(value)}
          onCompositionChange={({ composing: active }) => composing.set(active)} onBlur={() => composing.set(false)} />
        <PanelAction label={props.t("chat.panel.review_read")} disabled={busy() || composing() || !revision(version())}
          onPress={() => { if (target && !composing() && revision(version())) void load({ ...target, revision: version() }); }} />
      </View></If>
      <If when={page()}>{result => <View class="gap-2">
        <View class="flex-row flex-wrap gap-2">
          <Each of={result().options}>{(_, i) => <PanelAction tone={i() === index() ? "primary" : "neutral"}
            label={props.t("chat.panel.review_option", { number: String(i() + 1) })} onPress={() => select(i())} />}</Each>
        </View>
        <If when={preview()}>{option => <PanelSection>
          <Text>{`v${option().source.revision} · ${option().title}`}</Text>
          <Text>{decision()}</Text>
          <Canvas class="h-56 rounded-md border border-border" accessibilityLabel={props.t("chat.panel.review_preview")}
            draw={(cx, size) => option().draw(cx, size, paint, images(), props.t("chat.panel.canvas_html_frame"))} />
          <If when={unavailable()}><PanelStatus message={props.t("chat.panel.canvas_original_missing")} /></If>
          <If when={!option().shapes.length}><Text>{props.t("chat.panel.review_empty")}</Text></If>
          <If when={option().shapes.length > SUMMARY_SIZE}><View class="flex-row flex-wrap gap-2">
            <PanelAction label={props.t("chat.panel.review_previous_shapes")} disabled={!summary()}
              onPress={() => summary.set(Math.max(0, summary() - SUMMARY_SIZE))} />
            <Text>{`${summary() + 1}–${Math.min(summary() + SUMMARY_SIZE, option().shapes.length)} / ${option().shapes.length}`}</Text>
            <PanelAction label={props.t("chat.panel.review_next_shapes")} disabled={summary() + SUMMARY_SIZE >= option().shapes.length}
              onPress={() => summary.set(summary() + SUMMARY_SIZE)} />
          </View></If>
          <Each of={option().shapes.slice(summary(), summary() + SUMMARY_SIZE)}>{(shape, i) =>
            <Text>{shape().text || shape().title || shape().label ||
              `#${summary() + i() + 1} · (${shape().x}, ${shape().y}) · ${shape().w} × ${shape().h}`}</Text>}</Each>
          <Text>{props.t("chat.panel.review_notes")}</Text>
          <Each of={current()?.annotations ?? []}>{note => <Text>{note().text}</Text>}</Each>
        </PanelSection>}</If>
      </View>}</If>
    </View></Scroll>
  </View>;
}
