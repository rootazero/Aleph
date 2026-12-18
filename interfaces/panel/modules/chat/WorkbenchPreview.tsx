import { Text, View, WebView } from "nsh";

// Accept only the exact grammar emitted by the Core table formatter. Never forward source markup.
export function offlineTable(html: string): string {
  if (!html || html.length > 1024 * 1024 || !html.startsWith("<table>") || !html.endsWith("</table>")) return "";
  const rows = html.slice(7, -8).split("</tr><tr>");
  if (!rows[0].startsWith("<tr>") || !rows[rows.length - 1].endsWith("</tr>")) return "";
  rows[0] = rows[0].slice(4);
  rows[rows.length - 1] = rows[rows.length - 1].slice(0, -5);
  let body = "";
  for (const row of rows) {
    if (!row.startsWith("<td>") || !row.endsWith("</td>")) return "";
    body += "<tr>";
    for (const cell of row.slice(4, -5).split("</td><td>")) {
      if (/[<>]|&(?!(?:amp|lt|gt);)/.test(cell)) return "";
      body += `<td>${cell}</td>`;
    }
    body += "</tr>";
  }
  return `<!doctype html><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="default-src 'none'; base-uri 'none'; form-action 'none'; style-src 'unsafe-inline'"><style>body{font:16px system-ui;color:#222;background:white}table{border-collapse:collapse}td{border:1px solid #aaa;min-width:6em;padding:8px;white-space:pre-wrap}</style><table>${body}</table>`;
}

export function WorkbenchPreview(props: { html: string; revision: string }) {
  const safe = offlineTable(props.html);
  return <View class="flex-1 min-h-0">
    <Text>{`HTML · v${props.revision}`}</Text>
    <If when={safe} else={<Text>Invalid preview</Text>}>
      <WebView class="flex-1" html={safe} allowNavigation={[]} />
    </If>
  </View>;
}
