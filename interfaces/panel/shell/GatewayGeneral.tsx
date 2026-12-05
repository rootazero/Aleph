import { locale, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { newIdempotencyKey } from "../modules/chatIdempotency";
import { HOST_UNAVAILABLE, RpcError, type PanelSdk } from "./sdk";

const options = [
  { value: null, en: "System language", zh: "系统语言" },
  { value: "en", en: "English", zh: "英语" },
  { value: "zh", en: "Chinese", zh: "简体中文" },
] as const;

type Language = string | null;
type GeneralConfig = { language?: Language };
type ConfigReload = { ok: boolean; reloaded: string[]; failed: { subsystem: string }[] };

function languageOption(value: Language): Language {
  if (value?.toLowerCase().startsWith("zh")) return "zh";
  if (value?.toLowerCase().startsWith("en")) return "en";
  return null;
}

export function GatewayGeneral(props: { sdk: PanelSdk; showHeading: boolean; onLanguage(language: Language): void }) {
  const { sdk } = props;
  const config = signal<GeneralConfig | null>(null);
  const pending = signal(false);
  const readRequired = signal(false);
  const error = signal<string | null>(null);
  const notice = signal<string | null>(null);
  const chinese = () => (config()?.language ?? locale()).toLowerCase().startsWith("zh");
  const text = (en: string, zh: string) => chinese() ? zh : en;

  async function read() {
    const result = await sdk.invoke("general_config.get") as GeneralConfig;
    if (!sdk.active()) return;
    config.set(result);
    props.onLanguage(result.language ?? null);
    readRequired.set(false);
  }

  async function perform(operation: () => Promise<void>, writing = false) {
    if (!sdk.active() || pending() || (writing && readRequired())) return;
    pending.set(true);
    error.set(null);
    notice.set(null);
    try {
      await operation();
    } catch (failure) {
      if (!sdk.active()) return;
      if (writing && failure instanceof RpcError && failure.code === HOST_UNAVAILABLE) {
        readRequired.set(true);
        error.set(text("The outcome is unknown. Refresh before retrying.", "操作结果未知，请先刷新再重试。"));
      } else {
        error.set((failure as Error).message);
      }
    } finally {
      if (sdk.active()) pending.set(false);
    }
  }

  function choose(language: Language) {
    void perform(async () => {
      await sdk.invoke("general_config.update", { language, idempotency_key: newIdempotencyKey() });
      // The write is confirmed independently of the following read.
      if (!sdk.active()) return;
      readRequired.set(true);
      await read();
      if (sdk.active()) notice.set(text("Language saved", "语言已保存"));
    }, true);
  }

  function reload() {
    void perform(async () => {
      const result = await sdk.invoke("config.reload", { idempotency_key: newIdempotencyKey() }) as ConfigReload;
      if (!sdk.active()) return;
      readRequired.set(true);
      await read();
      if (!sdk.active()) return;
      if (result.ok) notice.set(text("Configuration reloaded", "配置已重载"));
      else error.set(`${text("Subsystems that failed to reload", "重载失败的子系统")} ${result.failed.map((row) => row.subsystem).join(", ")}`);
    }, true);
  }

  void perform(read);

  return (
    <View class="gap-3 rounded-(--radius) border border-border bg-card p-3">
      <If when={props.showHeading}><Text class="text-lg text-foreground">{text("General", "通用")}</Text></If>
      <If when={config()}>
        <Text class="text-muted-foreground">{text("Language", "语言")}</Text>
        <View class="flex-row flex-wrap gap-2">
          <Each of={options} key={(option) => option.en}>
            {(option) => {
              const chosen = () => languageOption(config()?.language ?? null) === option().value;
              const label = () => text(option().en, option().zh);
              return <Button accessibilityLabel={label()} disabled={pending() || readRequired() || chosen()}
                class={`rounded-(--radius) border px-3 py-1 ${chosen() ? "border-primary" : "border-border"}`}
                onPress={() => choose(option().value)}>
                <Text class={chosen() ? "text-foreground" : "text-muted-foreground"}>{chosen() ? `${label()} ✓` : label()}</Text>
              </Button>;
            }}
          </Each>
        </View>
      </If>
      <View class="flex-row flex-wrap gap-2">
        <If when={config()}><Button disabled={pending() || readRequired()} onPress={reload}
          class="rounded-(--radius) border border-border px-3 py-1"><Text>{text("Reload configuration", "重载配置")}</Text></Button></If>
        <Button disabled={pending()} onPress={() => void perform(read)}
          class="rounded-(--radius) border border-border px-3 py-1"><Text>{text("Refresh general settings", "刷新通用设置")}</Text></Button>
      </View>
      <If when={notice()}>{(message) => <Text accessibilityLiveRegion="polite">{message()}</Text>}</If>
      <If when={error()}>{(message) => <Text class="text-destructive" accessibilityLiveRegion="polite">{message()}</Text>}</If>
    </View>
  );
}
