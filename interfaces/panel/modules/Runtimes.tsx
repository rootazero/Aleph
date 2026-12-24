import { type Translator, type MessageRef, messageSignal, resolveMessage } from "../i18n";
import { cleanup, Scroll, signal, Text, View } from "nsh";
import { Progress } from "nsh/base";
import { PANEL_PAGE_BODY, PanelAction, PanelEmpty, PanelHeader, PanelSection, PanelStatus } from "../ui";
import { type PanelSdk, RpcError } from "../shell/sdk";

const STATUS = {
  missing: { symbol: "×", label: (t: Translator) => t("operations.panel.missing"), color: "text-muted-foreground" },
  bootstrapping: { symbol: "…", label: (t: Translator) => t("operations.panel.installing"), color: "text-primary" },
  ready: { symbol: "✓", label: (t: Translator) => t("operations.panel.ready"), color: "text-green-700 dark:text-green-400" },
  stale: { symbol: "?", label: (t: Translator) => t("operations.panel.needs_verification"), color: "text-amber-600 dark:text-amber-400" },
  unsupported: { symbol: "⊘", label: (t: Translator) => t("operations.panel.unsupported_on_this_gateway"), color: "text-muted-foreground" },
};

type Runtime = {
  name: string;
  status: Exclude<keyof typeof STATUS, "unsupported">;
  bin_path?: string | null;
  version?: string | null;
  llm_hint?: string | null;
  deps?: string[];
  supported_on_current_os: boolean;
};

type InstallState =
  | { phase: "submitting" | "installing"; attempt?: symbol }
  | { phase: "failed" | "unconfirmed"; detail: string | MessageRef };

function inProgress(state?: InstallState) {
  return state?.phase === "submitting" || state?.phase === "installing";
}

export function Runtimes(props: { sdk: PanelSdk; t: Translator }) {
  const { sdk } = props;
  const { t } = props;
  const rows = signal<Runtime[] | null>(null);
  const pending = signal(false);
  const failure = messageSignal(props.t);
  const installs = signal(new Map<string, InstallState>());
  let listRevision = 0;
  let mounted = true;
  cleanup(() => { mounted = false; });
  const active = () => mounted && sdk.active();
  const refused = (error: unknown) => error instanceof RpcError && error.code === -32000;
  const adminRequired = (): MessageRef => ({ key: "operations.panel.runtime_settings_require_administrator_permission", args: undefined });
  const unconfirmed = (): MessageRef => ({ key: "operations.panel.could_not_confirm_runtime_installation", args: undefined });

  async function load(method: "runtimes.list" | "runtimes.refresh") {
    if (!active()) return;
    const revision = ++listRevision;
    const current = () => active() && revision === listRevision;
    pending.set(true);
    failure.set("");
    try {
      const response = await sdk.invoke(method) as { runtimes?: Runtime[] } | null;
      if (!current()) return;
      if (!Array.isArray(response?.runtimes)) throw new Error("Missing runtime inventory");
      rows.set(response.runtimes);
      const next = new Map(installs());
      for (const runtime of response.runtimes) {
        const installation = next.get(runtime.name);
        // A probe can report Missing while the installer is still running.
        if (installation?.phase !== "installing" || installation.attempt !== undefined) continue;
        if (runtime.status === "ready" || runtime.status === "stale") next.delete(runtime.name);
      }
      installs.set(next);
    } catch (error) {
      if (!current()) return;
      rows.set(null);
      if (refused(error)) {
        installs.set(new Map());
        failure.set(adminRequired());
      } else {
        failure.set({ key: "operations.panel.could_not_load_runtimes", args: undefined });
      }
    } finally {
      if (current()) pending.set(false);
    }
  }

  function setInstall(name: string, state?: InstallState) {
    const next = new Map(installs());
    if (state) next.set(name, state);
    else next.delete(name);
    installs.set(next);
  }

  async function install(name: string) {
    if (!active() || pending() || inProgress(installs().get(name))) return;
    const attempt = Symbol();
    setInstall(name, { phase: "submitting", attempt });
    const current = () => {
      if (!active()) return;
      const state = installs().get(name);
      if (state && "attempt" in state && state.attempt === attempt) return state;
    };
    try {
      const result = await sdk.invoke("runtimes.install", { capability: name }) as { accepted?: boolean } | null;
      if (!current()) return;
      if (result?.accepted !== true) throw new Error("Installation was not accepted.");
      setInstall(name, { phase: "installing" });
      void load("runtimes.list");
    } catch (error) {
      const state = current();
      if (!state) return;
      if (state.phase === "installing") {
        setInstall(name, { phase: "installing" });
        void load("runtimes.list");
      } else if (refused(error)) {
        setInstall(name, { phase: "failed", detail: adminRequired() });
      } else {
        setInstall(name, { phase: "unconfirmed", detail: unconfirmed() });
        void load("runtimes.list");
      }
    }
  }

  cleanup(sdk.on("runtimes.install.progress", ({ topic, data }) => {
    if (!active() || topic !== "runtimes.install.progress") return;
    const event = data as { step?: string; status?: string; error?: string; stderr?: string } | null;
    const name = event?.step;
    if (typeof name !== "string" || !name) return;
    switch (event.status) {
      case "started": {
        const state = installs().get(name);
        setInstall(name, { phase: "installing", attempt: state && "attempt" in state ? state.attempt : undefined });
        break;
      }
      case "failed":
        setInstall(name, { phase: "failed", detail: event.error || event.stderr || { key: "operations.panel.installation_failed", args: undefined } });
        void load("runtimes.list");
        break;
      case "done":
        setInstall(name);
        void load("runtimes.list");
        break;
    }
  }));
  cleanup(sdk.on("connection.", ({ topic }) => {
    if (topic === "connection.warning" || topic === "connection.stale") void load("runtimes.list");
  }));
  void load("runtimes.list");

  return <>
    <PanelHeader title={t("operations.panel.runtimes")}>
      <PanelAction onPress={() => void load("runtimes.refresh")} disabled={pending()} label={t("operations.panel.rescan_runtimes")} />
    </PanelHeader>
    <View class={PANEL_PAGE_BODY}>
      <Text class="text-sm text-muted-foreground">{t("operations.panel.view_the_language_runtimes_and_command_line_tools_available_to")}</Text>
      <If when={pending()}><PanelStatus message={t("operations.panel.checking_runtimes")} /></If>
      <If when={failure()}>{(message) => <PanelStatus error message={message()} />}</If>
      <Scroll class="min-h-0 flex-1" scrollbar>
        <View class="gap-2">
          <If when={rows()?.length === 0}><PanelEmpty text={t("operations.panel.no_runtimes_listed_by_the_gateway")} /></If>
          <Each of={rows() ?? []} key={(runtime) => runtime.name}>
            {(runtime) => {
              const state = () => installs().get(runtime().name);
              const installing = () => inProgress(state()) || runtime().status === "bootstrapping";
              const status = () => {
                const entry = runtime();
                if (installing()) return STATUS.bootstrapping;
                if (entry.status === "missing" && !entry.supported_on_current_os) return STATUS.unsupported;
                return STATUS[entry.status];
              };
              const installationLabel = () => t("operations.panel.installing_name", { name: String(runtime().name) });
              const detail = () => {
                const operation = state();
                return operation && "detail" in operation ? resolveMessage(t, operation.detail) : undefined;
              };
              return <PanelSection>
                <View class="flex-row flex-wrap items-start justify-between gap-2">
                  <View class="min-w-0 flex-1 flex-row items-start gap-2">
                    <View accessibilityElementsHidden={true}>
                      <Text class={`font-mono font-semibold ${status()?.color ?? "text-muted-foreground"}`}>{status()?.symbol ?? "?"}</Text>
                    </View>
                    <View class="min-w-0 flex-1 gap-1">
                      <View class="flex-row flex-wrap items-baseline gap-2">
                        <Text class="text-sm font-semibold text-foreground">{runtime().name}</Text>
                        <If when={runtime().version}>{(version) => <Text class="text-xs tabular-nums text-muted-foreground">{version()}</Text>}</If>
                      </View>
                      <Text class={`text-sm ${status()?.color ?? "text-foreground"}`}>{status()?.label(t) ?? runtime().status}</Text>
                      <If when={runtime().bin_path}>{(path) => <Text class="font-mono text-xs text-muted-foreground">{path()}</Text>}</If>
                      <If when={runtime().llm_hint}>{(hint) => <Text class="text-sm text-muted-foreground">{hint()}</Text>}</If>
                      <If when={runtime().deps?.length}><Text class="text-xs text-muted-foreground">{t("operations.panel.dependencies")} · {runtime().deps?.join(", ")}</Text></If>
                    </View>
                  </View>
                  <If when={runtime().status === "missing" && runtime().supported_on_current_os}>
                    <PanelAction tone="primary" disabled={installing() || pending()} onPress={() => void install(runtime().name)}
                      label={installing() ? installationLabel() : t("operations.panel.install_name", { name: String(runtime().name) })} />
                  </If>
                </View>
                <If when={runtime().status === "missing" && !runtime().supported_on_current_os}>
                  <Text class="text-sm text-muted-foreground">{t("operations.panel.manual_installation_required_automatic_installation_is_unavailable_on_this_gateway")}</Text>
                </If>
                <If when={installing() && runtime().supported_on_current_os}>
                  <Progress value={0} indeterminate accessibilityLabel={installationLabel()} />
                </If>
                <If when={detail()}>{(message) => <PanelStatus error message={message()} />}</If>
              </PanelSection>;
            }}
          </Each>
        </View>
      </Scroll>
    </View>
  </>;
}
