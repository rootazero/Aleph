import type { Translator } from "../../i18n";
import { Text, View, WebView } from "nsh";

// Only allow Core's fixed, attribute-free tags and escaped text.
export function offlineTable(html: string): string {
  if (!html || html.length > 1024 * 1024) return "";
  const allowed: Record<string, string[]> = {
    root: ["table", "h1", "p", "ul"], table: ["tr"], tr: ["td"], ul: ["li"], td: ["strong", "em"], strong: ["em"],
  };
  const stack = ["root"];
  for (const token of html.split(/(<\/?(?:table|tr|td|strong|em|h1|p|ul|li)>)/)) {
    if (!token) continue;
    const parent = stack[stack.length - 1];
    if (/^<\/(?:table|tr|td|strong|em|h1|p|ul|li)>$/.test(token)) {
      if (stack.pop() !== token.slice(2, -1)) return "";
    } else if (token.startsWith("<")) {
      const tag = token.slice(1, -1);
      if (!token.endsWith(">") || !allowed[parent]?.includes(tag)) return "";
      stack.push(tag);
    } else if (!["td", "strong", "em", "h1", "p", "li"].includes(parent) || /[<>]|&(?!(?:amp|lt|gt);)/.test(token)) return "";
  }
  if (stack.length !== 1) return "";
  return `<!doctype html><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="default-src 'none'; base-uri 'none'; form-action 'none'; style-src 'unsafe-inline'"><style>body{font:16px system-ui;color:#222;background:white}p,li{white-space:pre-wrap}table{border-collapse:collapse}td{border:1px solid #aaa;min-width:6em;padding:8px;white-space:pre-wrap}</style>${html}`;
}

export function WorkbenchPreview(props: { t: Translator; html: string; revision: string }) {
  const safe = offlineTable(props.html);
  return <View class="flex-1 min-h-0">
    <Text>{props.t("transcript.panel.html_v_revision", { revision: String(props.revision) })}</Text>
    <If when={safe} else={<Text>{props.t("transcript.panel.invalid_preview")}</Text>}>
      <WebView class="flex-1" html={safe} allowNavigation={[]} />
    </If>
  </View>;
}
