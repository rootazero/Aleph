import { cleanup, effect, signal, Text, untracked, View } from "nsh";
import type { Translator } from "../../i18n";
import type { PanelSdk } from "../../shell/sdk";
import { PanelAction } from "../../ui";
import { newIdempotencyKey } from "../chatIdempotency";
import type { AnswerRow } from "./ChatAnswer";
import { sameKey, sheetPermission, type Draft, type Receipt, type ResourceKey } from "./workbenchDraft";
import { isRevision } from "./workspaceReads";
import type { ResultLink } from "./workspaceReferences";

type Source = { source_seq: string; run_id: string; block_id: string; revision: string; series_id: string };
type LinkedSheet = { key: ResourceKey; source: Source; factor: number | null };
export type AnswerSheets = {
  sdk: PanelSdk;
  identity(): string | null;
  owner(): string | null;
  session(): string | null;
  project(): string | undefined;
  canOpen(): boolean;
  current(row: AnswerRow): boolean;
  navigation(begin?: boolean): string;
  setTitle(read: () => string | undefined): void;
  open(link: ResultLink): void;
  back(instance: string, source: Source): boolean;
};

export function matchesAnswer(row: AnswerRow, instance: string, source: Source) {
  const { block, run_id, revision, session_instance } = row.answer;
  return !!row.source_seq && row.source_seq === source.source_seq && session_instance === instance &&
    run_id === source.run_id && revision === source.revision && block.id === source.block_id && block.complete &&
    block.series.some(s => s.id === source.series_id && s.rows.length > 0) && block.components.some(c =>
      (c.type === "table" || c.type === "chart") && c.reference === source.series_id);
}
function sameSource(a: Source, b: Source) {
  return a.source_seq === b.source_seq && a.run_id === b.run_id && a.block_id === b.block_id &&
    a.revision === b.revision && a.series_id === b.series_id;
}
function sheetKey(key: ResourceKey, session: string) {
  return key?.session === session && key.kind === "sheet" && typeof key.id === "string" && !!key.id.trim();
}
async function linked(sdk: PanelSdk, session: string, session_instance: string, target: { key: ResourceKey } | { source: Source }) {
  const result = await sdk.invokeOnConnection("workbench.list", { session, session_instance, presentation: "answer_sheet", ...target }) as
    { session_instance: string; sheets: LinkedSheet[] };
  if (result?.session_instance !== session_instance || !Array.isArray(result.sheets) || result.sheets.some(({ key, source, factor }) =>
    !sheetKey(key, session) || !source?.run_id || !source.block_id || !source.series_id || !isRevision(source.source_seq) ||
    !isRevision(source.revision) || (factor !== null && (!Number.isInteger(factor) || factor < 0 || factor > 10000)) ||
    ("key" in target ? !sameKey(key, target.key) : !sameSource(source, target.source)))) throw new Error("Invalid sheet association");
  return result.sheets;
}

export function ContinueAnalysis(props: { actions: AnswerSheets; row: AnswerRow; series: string; factor: number | null; original: string; t: Translator }) {
  const { actions, t, series } = props;
  const row = props.row, factor = props.factor;
  const { sdk } = actions;
  const { block, run_id, revision, session_instance } = row.answer;
  const source = { source_seq: row.source_seq!, run_id, block_id: block.id, revision, series_id: series };
  const owner = actions.owner(), session = actions.session()!;
  const busy = signal(false), failed = signal(false), options = signal<LinkedSheet[] | null>(null);
  const retryRequest = signal<string | undefined>(undefined);
  let mounted = true;
  cleanup(() => { mounted = false; });
  const active = () => mounted && !!owner && actions.owner() === owner && actions.current(props.row) &&
    props.factor === factor && matchesAnswer(props.row, session_instance, source);
  const writable = () => sheetPermission(sdk, session, "workbench.create");
  const memory = () => {
    const { endpoint, subject } = sdk.connection();
    const state = sdk.sheetMemory?.(session, JSON.stringify(["answer_sheet", endpoint, subject, actions.project(), session_instance, source, factor]));
    if (state) state.view = "sheet";
    return state;
  };
  async function choose(selected?: LinkedSheet) {
    if (busy() || !active() || (selected && !actions.canOpen())) return;
    const navigation = actions.navigation(!!selected);
    busy.set(true); failed.set(false);
    try {
      const sheets = await linked(sdk, session, session_instance, { source });
      if (!active() || actions.navigation() !== navigation) return;
      options.set(sheets);
      retryRequest.set(memory()?.answerRequest);
      if (selected && sheets.some(s => sameKey(s.key, selected.key) && s.factor === selected.factor)) open(selected.key);
    } catch { if (active()) { options.set(null); failed.set(true); } }
    finally { if (mounted) busy.set(false); }
  }
  function open(key: ResourceKey, created = false) {
    options.set(null);
    if (!actions.canOpen()) return;
    actions.open({ ref: { type: "object", key }, instance: session_instance,
      current: () => active() && actions.canOpen() && (!created || writable()) });
  }
  async function save() {
    if (!options() || busy() || !active() || !writable() || !actions.canOpen()) return;
    const state = memory();
    if (!state) return;
    // A previous mount may have confirmed the request shown by this control.
    if (retryRequest() !== state.answerRequest) return choose();
    const navigation = actions.navigation(true);
    busy.set(true);
    // Core allocates the key. Replaying the same request is the receipt lookup before that key is known.
    const request_id = state.answerRequest ??= newIdempotencyKey();
    try {
      const receipt = await sdk.invokeOnConnection("workbench.create", { session, session_instance, presentation: "answer_sheet",
        source, request_id, ...(factor === null ? {} : { factor }) }) as Receipt;
      if (state.answerRequest !== request_id) return;
      if (receipt?.request_id !== request_id || !sheetKey(receipt.key, session) || !isRevision(receipt.revision) || receipt.revision === "0") throw new Error("Invalid receipt");
      state.answerRequest = undefined;
      if (!active() || !writable() || memory() !== state) return;
      if (actions.navigation() === navigation) open(receipt.key, true);
      else options.set(null);
    } catch { if (active()) retryRequest.set(request_id); }
    finally { if (mounted) busy.set(false); }
  }
  return <View class="gap-1 items-start">
    <PanelAction tone="quiet" label={t("chat.panel.answer_continue")} disabled={busy()} onPress={() => options() ? options.set(null) : void choose()} />
    <If when={failed()}><Text>{t("chat.panel.sheet_editor_cannot_load_list")}</Text></If>
    <If when={options()}>{items => <View class="gap-1 min-w-0">
      <If when={factor !== null}><Text>{t("chat.panel.answer_trial", { original: props.original, current: String(factor) })}</Text></If>
      <Each of={items()} key={s => s.key.id}>{sheet => <View class="gap-1">
        <Text>{sheet().key.id}</Text>
        <If when={sheet().factor !== null}><Text>{t("chat.panel.answer_saved_factor", { factor: String(sheet().factor) })}</Text></If>
        <PanelAction label={t("chat.panel.answer_open_latest")} disabled={busy() || !actions.canOpen()} onPress={() => void choose(sheet())} />
      </View>}</Each>
      <If when={!items().length}><Text>{t("chat.panel.answer_no_sheet")}</Text></If>
      <If when={writable()}>
        <If when={retryRequest()}><Text>{t("chat.panel.sheet_editor_creation_unconfirmed_retry")}</Text></If>
        <PanelAction label={retryRequest() ? t("chat.panel.sheet_editor_retry_creation") : t("chat.panel.answer_save_new")}
          disabled={busy() || !actions.canOpen()} onPress={() => void save()} />
      </If>
    </View>}</If>
  </View>;
}

export function OriginalMessage(props: { actions: AnswerSheets; draft: Draft; t: Translator }) {
  const { actions, draft, t } = props;
  const key = draft.key, instance = draft.instance(), owner = actions.identity();
  const origin = signal<Source | null>(null), revoked = signal(false);
  const failed = signal(false), busy = signal(false);
  let mounted = true;
  cleanup(() => { mounted = false; });
  const needsLookup = signal(true);
  const active = () => mounted && !!owner && owner === actions.owner() && actions.session() === key.session && draft.current() && draft.instance() === instance;
  actions.setTitle(() => origin() && !revoked() && active() ? t("chat.panel.answer_sheet_title", { id: key.id.slice(-8) }) : undefined);
  async function check(jump: boolean) {
    if (!instance || !active() || busy()) return;
    const navigation = actions.navigation(jump);
    if (!jump) failed.set(false);
    busy.set(true);
    try {
      const sheets = await linked(actions.sdk, key.session, instance, { key });
      if (!active()) return;
      const source = sheets.length === 1 ? sheets[0].source : null;
      if (!jump) { needsLookup.set(false); origin.set(source); }
      else if (navigation === actions.navigation() && draft.status() === "saved") {
        const original = origin();
        const matches = source && original && sameSource(source, original);
        if (sheets.length <= 1) revoked.set(!matches);
        failed.set(!matches || !actions.back(instance, original));
      }
    } catch {
      if (active()) { needsLookup.set(false); failed.set(true); }
    }
    finally { if (mounted) busy.set(false); }
  }
  effect(() => {
    if (needsLookup() && active() && !busy()) untracked(() => { void check(false); });
  });
  return <If when={active()}>
    <If when={origin()}><PanelAction label={t("chat.panel.answer_back")} disabled={busy() || draft.status() !== "saved"}
      onPress={() => void check(true)} /></If>
    <If when={failed()}><Text>{t("chat.panel.answer_missing")}</Text>
      <If when={!origin()}><PanelAction label={t("workbench.panel.retry")} disabled={busy()} onPress={() => needsLookup.set(true)} /></If>
    </If>
  </If>;
}
