import type { Translator } from "../i18n";
import { signal, Text, View, type JSX } from "nsh";
import { graphemeEnds } from "../modules/chat/liveTextReveal";
import { PanelAction } from "../ui";
import type { PanelSdk } from "./sdk";

export function SidebarIdentity(props: { sdk: PanelSdk; t: Translator }): JSX.Element {
  const identity = signal<{ name: string | null } | "loading" | "failed">("loading");
  async function load() {
    const sdk = props.sdk;
    try {
      const { user } = await sdk.invoke("users.me") as { user: { display_name: string } | null };
      if (sdk.active()) identity.set({ name: user?.display_name?.trim() || null });
    } catch {
      if (sdk.active()) identity.set("failed");
    }
  }
  void load();
  const name = () => {
    const current = identity();
    return typeof current === "string" ? "" : current.name ?? props.t("shell_navigation.panel.local_user");
  };
  const initial = () => {
    const text = name();
    for (const end of graphemeEnds(text)) return text.slice(0, end);
    return "…";
  };
  return <View class="flex-1 min-w-0 flex-row items-center gap-2">
    <View class="size-8 items-center justify-center rounded-full bg-sidebar-primary" accessibilityElementsHidden>
      <Text class="text-sm font-semibold text-primary-foreground">{initial()}</Text>
    </View>
    <If when={identity() === "failed"} else={
      <Text class="flex-1 truncate text-sm font-medium text-sidebar-foreground" tooltip={name()}>{name()}</Text>
    }>
      <PanelAction tone="quiet" label={props.t("shell_navigation.panel.retry_account")} onPress={() => { identity.set("loading"); void load(); }} />
    </If>
  </View>;
}
