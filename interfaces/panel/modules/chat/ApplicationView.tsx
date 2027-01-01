import { cleanup, effect, Scroll, signal, Text, untracked, View } from "nsh";
import type { Translator } from "../../i18n";
import type { PanelSdk } from "../../shell/sdk";
import { PanelAction, PanelStatus } from "../../ui";
import { covers } from "./workspaceReads";

type Reader = Pick<PanelSdk, "active" | "connection" | "workspaceGeneration" | "invokeOnConnection">;
type Context = Readonly<{ session: string; instance: string }>;
export type ApplicationSelection = Readonly<{ id: string; revision: string }>;
type Query = { kind: "heads"; after?: string } | { kind: "versions"; id: string; before?: string }
  | ({ kind: "exact" } & ApplicationSelection);
type Summary = ApplicationSelection & { summary: string; reason?: "remote_read_only" | "runtime_unavailable" };

const validId = (id: string) => typeof id === "string" && /^[A-Za-z0-9_-]{1,64}$/.test(id);
const revision = (value: unknown): value is string => typeof value === "string" && value !== "0" && covers("18446744073709551615", value);
const record = (value: unknown, keys: string[]): value is Record<string, unknown> =>
  !!value && typeof value === "object" && !Array.isArray(value) && Object.keys(value).every(key => keys.includes(key));
function available(sdk: Reader) {
  const state = sdk.connection();
  return sdk.active() && state.state === "connected" && !!state.subject?.trim() && !!state.endpoint.trim() &&
    state.live_events === true && state.workspace_v1 === true && state.workspace_apps_v1 === true;
}

export async function readApplications(sdk: Reader, { session, instance }: Context, query: Query): Promise<Summary[]> {
  const invalid = () => new Error("Invalid application summary");
  if (!available(sdk) || !session.trim() || !instance.trim() || new TextEncoder().encode(instance).length > 256) throw invalid();
  const params: Record<string, unknown> = { session, instance, action: query.kind === "versions" ? "versions" : "summary" };
  if (query.kind === "heads") {
    if (query.after !== undefined) {
      if (!validId(query.after)) throw invalid();
      params.after = query.after;
    }
  } else {
    if (!validId(query.id)) throw invalid();
    params.key = { session, kind: "application", id: query.id };
    if (query.kind === "exact") {
      if (!revision(query.revision)) throw invalid();
      params.revision = query.revision;
    } else if (query.before !== undefined) {
      if (!revision(query.before)) throw invalid();
      params.before = query.before;
    }
  }
  const page = await sdk.invokeOnConnection("workbench.application", params);
  if (!available(sdk) || !record(page, ["session_instance", "items"]) || page.session_instance !== instance ||
      !Array.isArray(page.items) || page.items.length > (query.kind === "exact" ? 1 : 16)) throw invalid();
  let after = query.kind === "heads" ? query.after : undefined;
  let before = query.kind === "versions" ? query.before : undefined;
  const summaries: Summary[] = [];
  for (const row of page.items) {
    if (!record(row, ["key", "revision", "summary", "runnable", "reason"]) || !record(row.key, ["session", "kind", "id"])) throw invalid();
    const { key, revision: rev, summary, runnable, reason } = row;
    const id = key.id;
    if (key.session !== session || key.kind !== "application" || typeof id !== "string" || !validId(id) || !revision(rev) ||
        typeof summary !== "string" || !summary.trim() || new TextEncoder().encode(summary).length > 2048 ||
        (reason !== undefined && reason !== "remote_read_only" && reason !== "runtime_unavailable") || runnable !== (reason === undefined)) throw invalid();
    if (query.kind === "heads") {
      if (after !== undefined && id <= after) throw invalid();
      after = id;
    } else {
      if (id !== query.id || (query.kind === "exact" && rev !== query.revision) || (before !== undefined && covers(rev, before))) throw invalid();
      before = rev;
    }
    summaries.push({ id, revision: rev, summary, reason });
  }
  return summaries;
}

export function ApplicationView(props: {
  sdk: Reader; t: Translator; context(): Context | null; update(): number;
  selection(): ApplicationSelection | null; select(value: ApplicationSelection | null): void;
}) {
  const { sdk, t } = props;
  const rows = signal<Summary[]>([]);
  const pending = signal(false);
  const failure = signal<Query | null>(null);
  const next = signal<Query | null>(null);
  const history = signal(false);
  let current: (() => boolean) | undefined;
  let load: (query: Query) => void;
  cleanup(() => { current = undefined; });
  effect(() => {
    const context = props.context();
    const selection = props.selection();
    const update = props.update();
    const generation = sdk.workspaceGeneration();
    const enabled = available(sdk);
    untracked(() => {
      current = undefined;
      rows.set([]);
      next.set(null);
      failure.set(null);
      pending.set(false);
      history.set(false);
      if (!context || !enabled) return;
      const valid = (): boolean => {
        if (current !== valid || !available(sdk) || generation !== sdk.workspaceGeneration() || update !== props.update()) return false;
        const owner = props.context();
        const target = props.selection();
        return context.session === owner?.session && context.instance === owner.instance &&
          selection?.id === target?.id && selection?.revision === target?.revision;
      };
      current = valid;
      load = async query => {
        if (!valid() || pending()) return;
        pending.set(true);
        failure.set(null);
        next.set(null);
        try {
          const page = await readApplications(sdk, context, query);
          if (!valid()) return;
          const last = page[page.length - 1];
          if (page.length === 16) next.set(query.kind === "heads" ? { kind: "heads", after: last.id } :
            { kind: "versions", id: last.id, before: last.revision });
          if (query.kind === "versions") history.set(true);
          rows.update(previous => [...previous, ...page.filter(item => query.kind !== "versions" || item.revision !== selection?.revision)]);
        } catch {
          if (valid()) failure.set(query);
        } finally {
          if (valid()) pending.set(false);
        }
      };
      load(selection ? { kind: "exact", id: selection.id, revision: selection.revision } : { kind: "heads" });
    });
  });
  function choose(item: Summary | null) {
    if (current?.() && (!item || rows().includes(item))) props.select(item && { id: item.id, revision: item.revision });
  }
  return <Scroll scrollbar class="flex-1 min-h-0"><View class="gap-2 p-2">
    <Text class="text-foreground font-semibold">{t("workbench.application.title")}</Text>
    <If when={props.context() && available(sdk)} else={<PanelStatus message={t("workbench.application.missing")} />}>
      <If when={props.selection()}><PanelAction label={t("workbench.panel.back")} onPress={() => choose(null)} /></If>
      <Each of={rows()} key={row => `${row.id}:${row.revision}`}>{row => <View class="gap-2 p-2 rounded-md bg-muted">
        <Text class="text-foreground font-semibold">{t("workbench.application.name", { id: row().id })}</Text>
        <Text class="text-foreground">{t("workbench.application.version", { revision: row().revision })}</Text>
        <Text class="text-sm text-muted-foreground">{row().reason === "remote_read_only" ? t("workbench.application.remote") :
          row().reason === "runtime_unavailable" ? t("workbench.application.unavailable") : t("workbench.application.readonly")}</Text>
        <Text class="text-foreground">{row().summary}</Text>
        <If when={!props.selection()} else={<If when={props.selection()?.revision !== row().revision}>
          <PanelAction label={t("workbench.application.view", { revision: row().revision })} onPress={() => choose(row())} />
        </If>}><PanelAction label={t("workbench.application.open", { id: row().id })} onPress={() => choose(row())} /></If>
      </View>}</Each>
      <If when={pending()}><PanelStatus message={t("workbench.panel.loading")} /></If>
      <If when={failure()}><PanelStatus error message={t("workbench.application.error")} />
        <PanelAction label={t("workbench.panel.retry")} onPress={() => { const query = failure(); if (query) load(query); }} />
      </If>
      <If when={!pending() && !failure()}>
        <If when={!rows().length}><PanelStatus message={props.selection() ? t("workbench.application.missing") : t("workbench.application.empty")} /></If>
        <If when={props.selection() && rows().length && !history()}>
          <PanelAction label={t("workbench.application.history")} onPress={() => { const item = rows()[0]; if (item) load({ kind: "versions", id: item.id }); }} />
        </If>
        <If when={history() && rows().length === 1}><PanelStatus message={t("workbench.application.no_history")} /></If>
        <If when={next()}><PanelAction label={history() ? t("workbench.application.older") : t("workbench.application.more")}
          onPress={() => { const query = next(); if (query) load(query); }} /></If>
      </If>
    </If>
  </View></Scroll>;
}
