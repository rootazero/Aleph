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
type ActionKind = "retry" | "history" | "more" | "older";

function actionLabel(t: Translator, kind: ActionKind) {
  switch (kind) {
    case "retry": return t("workbench.panel.retry");
    case "history": return t("workbench.application.history");
    case "more": return t("workbench.application.more");
    case "older": return t("workbench.application.older");
  }
}
export type Summary = ApplicationSelection & { summary: string; reason?: "remote_read_only" | "runtime_unavailable" };

// Rust str::trim uses Unicode White_Space, unlike JavaScript trim.
const nonblank = (value: string) => /\P{White_Space}/u.test(value);
export const validApplicationId = (id: unknown): id is string => typeof id === "string" && /^[A-Za-z0-9_-]{1,64}$/.test(id);
export const validApplicationRevision = (value: unknown): value is string => typeof value === "string" && value !== "0" && covers("18446744073709551615", value);
const record = (value: unknown, keys: string[]): value is Record<string, unknown> =>
  !!value && typeof value === "object" && !Array.isArray(value) && Object.keys(value).every(key => keys.includes(key));
export function validApplicationInstance(instance: unknown): instance is string {
  return typeof instance === "string" && nonblank(instance) && new TextEncoder().encode(instance).length <= 256;
}
export function applicationsAvailable(sdk: Reader) {
  const state = sdk.connection();
  return sdk.active() && state.state === "connected" && !!state.subject?.trim() && !!state.endpoint.trim() &&
    state.live_events === true && state.workspace_v1 === true && state.workspace_apps_v1 === true;
}

export async function readApplications(sdk: Reader, { session, instance }: Context, request: Query): Promise<Summary[]> {
  const query = { ...request };
  const invalid = () => new Error("Invalid application summary");
  if (!applicationsAvailable(sdk) || !nonblank(session) || !validApplicationInstance(instance)) throw invalid();
  const params: Record<string, unknown> = { session, instance, action: query.kind === "versions" ? "versions" : "summary" };
  if (query.kind === "heads") {
    if (query.after !== undefined) {
      if (!validApplicationId(query.after)) throw invalid();
      params.after = query.after;
    }
  } else {
    if (!validApplicationId(query.id)) throw invalid();
    params.key = { session, kind: "application", id: query.id };
    if (query.kind === "exact") {
      if (!validApplicationRevision(query.revision)) throw invalid();
      params.revision = query.revision;
    } else if (query.before !== undefined) {
      if (!validApplicationRevision(query.before)) throw invalid();
      params.before = query.before;
    }
  }
  const page = await sdk.invokeOnConnection("workbench.application", params);
  if (!applicationsAvailable(sdk) || !record(page, ["session_instance", "items"]) || page.session_instance !== instance ||
      !Array.isArray(page.items) || page.items.length > (query.kind === "exact" ? 1 : 16)) throw invalid();
  let after = query.kind === "heads" ? query.after : undefined;
  let before = query.kind === "versions" ? query.before : undefined;
  const summaries: Summary[] = [];
  for (const row of page.items) {
    if (!record(row, ["key", "revision", "summary", "runnable", "reason"]) || !record(row.key, ["session", "kind", "id"])) throw invalid();
    const { key, revision: rev, summary, runnable, reason } = row;
    const id = key.id;
    if (key.session !== session || key.kind !== "application" || typeof id !== "string" || !validApplicationId(id) || !validApplicationRevision(rev) ||
        typeof summary !== "string" || !nonblank(summary) || new TextEncoder().encode(summary).length > 2048 ||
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
  initial?: Summary;
  navigationRevision?(): number;
  confirmed?(selection: ApplicationSelection | null): void;
  Action?: typeof PanelAction;
  sdk: Reader; t: Translator; context(): Context | null; update(): number;
  selection(): ApplicationSelection | null; select(value: ApplicationSelection | null): void;
}) {
  const { sdk, t, Action = PanelAction } = props;
  const rows = signal<Summary[]>([]);
  const pending = signal(false);
  const action = signal<{ kind: ActionKind; press(): void } | null>(null);
  const back = signal<(() => void) | undefined>(undefined);
  const history = signal(false);
  let initial = props.initial;
  let current: (() => boolean) | undefined;
  cleanup(() => { current = undefined; });
  effect(() => {
    const context = props.context();
    const selection = props.selection();
    const update = props.update();
    const generation = sdk.workspaceGeneration();
    const enabled = applicationsAvailable(sdk);
    untracked(() => {
      current = undefined;
      rows.set([]);
      action.set(null);
      back.set(undefined);
      pending.set(false);
      history.set(false);
      if (!context || !enabled) return;
      const valid = (): boolean => {
        if (current !== valid || !applicationsAvailable(sdk) || generation !== sdk.workspaceGeneration() || update !== props.update()) return false;
        const owner = props.context();
        const target = props.selection();
        return context.session === owner?.session && context.instance === owner.instance &&
          selection?.id === target?.id && selection?.revision === target?.revision;
      };
      current = valid;
      if (selection) back.set(() => { if (valid()) props.select(null); });
      // A retry of the same query is a new action, even within one authorization.
      function offer(kind: ActionKind, query: Query) {
        const press = () => {
          if (action()?.press === press) void load(query);
        };
        action.set({ kind, press });
      }
      const load = async (query: Query) => {
        if (!valid() || pending()) return;
        const navigation = props.navigationRevision?.();
        const confirm = (value: ApplicationSelection | null) => {
          if (navigation === props.navigationRevision?.()) props.confirmed?.(value);
        };
        pending.set(true);
        action.set(null);
        try {
          const seed = initial;
          initial = undefined;
          const page = query.kind === "exact" && seed && seed.id === query.id && seed.revision === query.revision
            ? [seed] : await readApplications(sdk, context, query);
          if (!valid()) return;
          const last = page[page.length - 1];
          if (query.kind === "exact" && !seed) confirm(last ? selection : null);
          if (query.kind === "exact" && last) offer("history", { kind: "versions", id: last.id });
          if (page.length === 16) {
            if (query.kind === "heads") offer("more", { kind: "heads", after: last.id });
            else offer("older", { kind: "versions", id: last.id, before: last.revision });
          }
          if (query.kind === "versions") history.set(true);
          rows.update(previous => [...previous, ...page.filter(item => query.kind !== "versions" || item.revision !== selection?.revision)]);
        } catch {
          if (valid()) {
            if (query.kind === "exact") confirm(null);
            offer("retry", query);
          }
        } finally {
          if (valid()) pending.set(false);
        }
      };
      load(selection ? { kind: "exact", id: selection.id, revision: selection.revision } : { kind: "heads" });
    });
  });
  function choose(item: Summary) {
    if (current?.() && rows().includes(item)) props.select({ id: item.id, revision: item.revision });
  }
  return <Scroll scrollbar class="flex-1 min-h-0"><View class="gap-2 p-2">
    <Text class="text-foreground font-semibold">{t("workbench.application.title")}</Text>
    <If when={props.context() && applicationsAvailable(sdk)} else={<PanelStatus message={t("workbench.application.missing")} />}>
      <If when={props.selection()}><Action label={t("workbench.panel.back_to_applications")} onPress={back()} /></If>
      <Each of={rows()} key={row => `${row.id}:${row.revision}`}>{row => <View class="gap-2 p-2 rounded-md bg-muted">
        <Text class="text-foreground font-semibold">{t("workbench.application.name", { id: row().id })}</Text>
        <Text class="text-foreground">{t("workbench.application.version", { revision: row().revision })}</Text>
        <Text class="text-sm text-muted-foreground">{row().reason === "remote_read_only" ? t("workbench.application.remote") :
          row().reason === "runtime_unavailable" ? t("workbench.application.unavailable") : t("workbench.application.readonly")}</Text>
        <Text class="text-foreground">{row().summary}</Text>
        <If when={!props.selection()} else={<If when={props.selection()?.revision !== row().revision}>
          <Action label={t("workbench.application.view", { revision: row().revision })} onPress={() => choose(row())} />
        </If>}><Action label={t("workbench.application.open", { id: row().id })} onPress={() => choose(row())} /></If>
      </View>}</Each>
      <If when={pending()}><PanelStatus message={t("workbench.panel.loading")} /></If>
      <If when={!pending()}>
        <If when={action()?.kind === "retry"}><PanelStatus error message={t("workbench.application.error")} /></If>
        <If when={!action() && !rows().length}>
          <PanelStatus message={props.selection() ? t("workbench.application.missing") : t("workbench.application.empty")} />
        </If>
        <If when={!action() && history() && rows().length === 1}><PanelStatus message={t("workbench.application.no_history")} /></If>
        <If when={action()}><Action label={actionLabel(t, action()!.kind)} onPress={action()?.press} /></If>
      </If>
    </If>
  </View></Scroll>;
}
