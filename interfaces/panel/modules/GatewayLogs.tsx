import { cleanup, Scroll, signal, Text, View } from "nsh";
import { Button, Radio, RadioGroup } from "nsh/base";
import { RpcError, type PanelSdk } from "../shell/sdk";

const LEVELS = ["All", "Error", "Warn", "Info", "Debug", "Trace"] as const;
const LIMITS = [50, 100, 200, 500] as const;
type Level = (typeof LEVELS)[number];
type Limit = (typeof LIMITS)[number];
type LogTail = { logs: string[]; file?: string | null };

export function GatewayLogs(props: { sdk: PanelSdk; onClose: () => void }) {
  const { sdk } = props;
  const level = signal<Level>("All");
  const limit = signal<Limit>(100);
  const data = signal<LogTail | null>(null);
  const loading = signal(false);
  const error = signal<string | null>(null);
  let version = 0;
  cleanup(() => { version += 1; });

  async function load() {
    if (!sdk.active()) return;
    const request = ++version;
    const current = () => version === request && sdk.active();
    const filter = level();
    data.set(null);
    loading.set(true);
    error.set(null);
    try {
      const result = await sdk.invoke("daemon.logs", filter === "All"
        ? { lines: limit() } : { lines: limit(), level: filter.toLowerCase() }) as LogTail | null;
      if (!current()) return;
      if (!Array.isArray(result?.logs)) throw new Error("Missing Gateway logs");
      data.set(result);
    } catch (failure) {
      if (!current()) return;
      const message = failure instanceof RpcError && failure.code === -32000
        ? "Gateway logs require administrator permission."
        : "Could not load Gateway logs. Try a smaller window or a specific level.";
      error.set(message);
    } finally {
      if (current()) loading.set(false);
    }
  }

  void load();
  return <View class="flex-1 gap-3 p-4">
    <View class="flex-row flex-wrap gap-2">
      <Button onPress={props.onClose}><Text>Back to Overview</Text></Button>
      <Button onPress={() => void load()} disabled={loading()}><Text>Refresh Gateway logs</Text></Button>
    </View>
    <Text class="font-semibold text-foreground">Gateway logs</Text>
    <Scroll class="flex-1" scrollbar>
      <View class="gap-2">
        <Text class="text-muted-foreground">Level</Text>
        <RadioGroup accessibilityLabel="Log level" class="flex-row flex-wrap gap-2">
          <Each of={LEVELS} key={(option) => option}>
            {(option) => <Radio checked={level() === option()} accessibilityLabel={`${option()} level`} onChange={({ checked }) => {
              if (checked && level() !== option()) {
                level.set(option());
                void load();
              }
            }}><Text>{option()}</Text></Radio>}
          </Each>
        </RadioGroup>
        <Text class="text-muted-foreground">Lines</Text>
        <RadioGroup accessibilityLabel="Log lines" class="flex-row flex-wrap gap-2">
          <Each of={LIMITS} key={(option) => option}>
            {(option) => <Radio checked={limit() === option()} accessibilityLabel={`${option()} log lines`} onChange={({ checked }) => {
              if (checked && limit() !== option()) {
                limit.set(option());
                void load();
              }
            }}><Text>{option()}</Text></Radio>}
          </Each>
        </RadioGroup>
        <If when={loading()}><Text class="text-muted-foreground">Loading Gateway logs…</Text></If>
        <If when={error()}><Text class="text-destructive">{error()}</Text></If>
        <If when={data()}>{(tail) => <View class="gap-2">
          <If when={tail().file}><Text class="text-muted-foreground">{tail().file}</Text></If>
          <If when={tail().logs.length === 0}><Text class="text-muted-foreground">No log entries.</Text></If>
          <Each of={tail().logs.map((line, index) => ({ line, index }))} key={(entry) => entry.index}>
            {(entry) => <Text class="text-foreground">{entry().line}</Text>}
          </Each>
        </View>}</If>
      </View>
    </Scroll>
  </View>;
}
