import type { Translator } from "../i18n";
import { openUrl, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import type { PanelSdk } from "./sdk";

export function BrowserPanelButton(props: { t: Translator; sdk: PanelSdk; path: string; label: string }) {
  const failed = signal(false);
  const open = async () => {
    const connection = props.sdk.connection();
    if (!props.sdk.active() || connection.state !== "connected" || !connection.browser_origin) return;
    failed.set(false);
    try {
      const { opened } = await openUrl(`${connection.browser_origin}/v1/panel/#${props.path}`);
      if (props.sdk.active()) failed.set(!opened);
    } catch {
      if (props.sdk.active()) failed.set(true);
    }
  };
  return <View class="items-start gap-2">
    <If when={props.sdk.connection().browser_origin} else={<Text>{props.t("browser.panel.browser_access_is_unavailable_for_this_connection")}</Text>}>
      <Button onPress={() => void open()}><Text>{props.label}</Text></Button>
      <If when={failed()}><Text>{props.t("browser.panel.could_not_open_the_browser")}</Text></If>
    </If>
  </View>;
}
