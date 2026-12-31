import { DesignReviewModel } from "aleph/panel";
import { cleanup, Scroll, signal, Text, View } from "nsh";
import type { Translator } from "../../i18n";
import { PERMISSION_DENIED, RESOURCE_NOT_FOUND, RpcError, type PanelSdk } from "../../shell/sdk";
import { PanelAction, PanelInput, PanelSection, PanelStatus } from "../../ui";
import { newIdempotencyKey } from "../chatIdempotency";
import { covers, isRevision } from "./workspaceReads";

type Entry = { review_id: string; revision: string };
type Source = { canvas_id: string; revision: string };
type Draft = Source & { title: string };
type Create = { review_id: string; request_id: string; sources: Source[] };
export type ReviewRetry = { pending?: { session: string; instance: string; canvasId: string; request: Create } };
type Option = { source: Source; decision: "adopt" | "keep" | "discard" | null; annotations: { text: string }[] };
type Preview = { title: string; shapes: { text?: string; title?: string; label?: string }[] };
type Page = { entry: Entry; options: (Option & Preview)[] };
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
  async function read(entry: Entry, expected?: Source[]): Promise<Page> {
    const model = new DesignReviewModel();
    try {
      const key = { session_instance: instance, review_id: entry.review_id, revision: entry.revision };
      let next = model.begin(key, await call("workbench.get", { ...scope, ...key }));
      while (next !== true) {
        verify(next && typeof next === "object");
        next = model.accept(await call("workbench.get", { ...scope, ...next as object }));
      }
      const { sources } = model.review() as { sources: Option[] };
      if (expected) verify(expected.length === sources.length && sources.every(({ source }, i) =>
        expected[i].canvas_id === source.canvas_id && expected[i].revision === source.revision));
      const options = sources.map(option => {
        const preview = model.preview(option.source) as Preview;
        verify(preview);
        return { ...option, title: preview.title, shapes: preview.shapes };
      });
      return { entry, options };
    } finally { model.dispose(); }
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
    page.set(null);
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
  cleanup(() => { mounted = false; });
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
            label={props.t("chat.panel.review_option", { number: String(i() + 1) })} onPress={() => index.set(i())} />}</Each>
        </View>
        <If when={current()}>{option => <PanelSection>
          <Text>{`v${option().source.revision} · ${option().title}`}</Text>
          <Text>{decision()}</Text>
          <Each of={option().shapes}>{shape => <Text>{shape().text ?? shape().title ?? shape().label ?? ""}</Text>}</Each>
          <Text>{props.t("chat.panel.review_notes")}</Text>
          <Each of={option().annotations}>{note => <Text>{note().text}</Text>}</Each>
        </PanelSection>}</If>
      </View>}</If>
    </View></Scroll>
  </View>;
}
