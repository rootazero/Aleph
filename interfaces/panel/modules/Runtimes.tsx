import { cleanup, Scroll, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { type PanelSdk, RpcError } from "../shell/sdk";

type Runtime = {
  name: string;
  status: "missing" | "bootstrapping" | "ready" | "stale";
  bin_path?: string | null;
  version?: string | null;
  llm_hint?: string | null;
  deps: string[];
  supported_on_current_os: boolean;
};

const statusLabels: Record<Runtime["status"], string> = {
  missing: "Missing",
  bootstrapping: "Installing",
  ready: "Ready",
  stale: "Needs verification",
};

export function Runtimes(props: { sdk: PanelSdk; onClose: () => void }) {
  const { sdk } = props;
  const rows = signal<Runtime[] | null>(null);
  const pending = signal(false);
  const failure = signal<string | null>(null);
  const installs = signal<Record<string, { pending: boolean; detail?: string }>>({});
  let listRevision = 0;
  let mounted = true;
  cleanup(() => { mounted = false; });
  const active = () => mounted && sdk.active();

  async function load(method: "runtimes.list" | "runtimes.refresh") {
    if (!active()) return;
    const revision = ++listRevision;
    const current = () => active() && revision === listRevision;
    pending.set(true);
    failure.set(null);
    try {
      const response = await sdk.invoke(method) as { runtimes?: Runtime[] } | null;
      if (!current()) return;
      if (!Array.isArray(response?.runtimes)) throw new Error("Missing runtime inventory");
      rows.set(response.runtimes);
    } catch (error) {
      if (!current()) return;
      rows.set(null);
      installs.set({});
      failure.set(error instanceof RpcError && error.code === -32000
        ? "Runtime settings require administrator permission."
        : "Could not load runtimes.");
    } finally {
      if (current()) pending.set(false);
    }
  }

  function setInstall(name: string, pending: boolean, detail?: string) {
    installs.set({ ...installs(), [name]: { pending, detail } });
  }

  async function install(name: string) {
    if (!active() || installs()[name]?.pending) return;
    setInstall(name, true);
    try {
      const result = await sdk.invoke("runtimes.install", { capability: name }) as { accepted?: boolean };
      if (!result?.accepted) throw new Error("Installation was not accepted.");
    } catch (error) {
      if (active()) setInstall(name, false, error instanceof RpcError && error.code === -32000
        ? "Runtime settings require administrator permission." : "Could not confirm runtime installation.");
    }
  }

  const stopProgress = sdk.on("runtimes.install.progress", ({ topic, data }) => {
    if (!active() || topic !== "runtimes.install.progress") return;
    const event = data as { step?: string; status?: string; error?: string; stderr?: string } | null;
    const name = event?.step;
    if (!name || !rows()?.some(runtime => runtime.name === name)) return;
    if (event.status === "started") setInstall(name, true);
    if (event.status === "failed") setInstall(name, false, event.error || event.stderr || "Installation failed.");
    if (event.status === "done") {
      setInstall(name, false);
      void load("runtimes.list");
    }
  });
  const stopConnection = sdk.on("connection.", () => {
    if (!active()) return;
    installs.set({});
    void load("runtimes.list");
  });
  cleanup(() => { stopProgress(); stopConnection(); });
  void load("runtimes.list");
  return (
    <View class="flex-1 gap-3 p-4">
      <View class="flex-row flex-wrap gap-2">
        <Button onPress={props.onClose}><Text>Back to Overview</Text></Button>
        <Button onPress={() => void load("runtimes.refresh")} disabled={pending()}><Text>Rescan runtimes</Text></Button>
      </View>
      <Text class="font-semibold text-foreground">Runtimes</Text>
      <If when={pending()}><Text class="text-muted-foreground">Checking runtimes…</Text></If>
      <If when={failure()}><Text class="text-destructive">{failure()}</Text></If>
      <Scroll class="flex-1" scrollbar>
        <View class="gap-2">
          <If when={rows()?.length === 0}><Text class="text-muted-foreground">No runtimes listed by the Gateway.</Text></If>
          <Each of={rows() ?? []} key={(runtime) => runtime.name}>
            {(runtime) => <View class="gap-1 rounded-md border border-border p-3">
              <Text class="font-semibold text-foreground">{runtime().name}</Text>
              <Text class="text-foreground">{runtime().supported_on_current_os
                ? statusLabels[runtime().status] ?? runtime().status : "Unsupported on this Gateway"}</Text>
              <If when={runtime().status === "missing" && runtime().supported_on_current_os}>
                <Button disabled={!!installs()[runtime().name]?.pending || pending()}
                  onPress={() => void install(runtime().name)}><Text>{installs()[runtime().name]?.pending
                    ? `Installing ${runtime().name}…` : `Install ${runtime().name}`}</Text></Button>
              </If>
              <If when={installs()[runtime().name]?.detail}><Text class="text-destructive">{installs()[runtime().name]?.detail}</Text></If>
              <If when={runtime().version}><Text class="text-muted-foreground">{runtime().version}</Text></If>
              <If when={runtime().bin_path}><Text class="text-muted-foreground">{runtime().bin_path}</Text></If>
              <If when={runtime().llm_hint}><Text class="text-muted-foreground">{runtime().llm_hint}</Text></If>
              <If when={runtime().deps.length > 0}>
                <Text class="text-muted-foreground">Dependencies · {runtime().deps.join(", ")}</Text>
              </If>
            </View>}
          </Each>
        </View>
      </Scroll>
    </View>
  );
}
