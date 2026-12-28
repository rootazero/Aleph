import { Canvas, Path2D, token } from "nsh";

// Workbench icons share the same viewport and stroke so their visual weight matches.
const paths = {
  alerts: "M3 12h10l-1.5-2V7a3.5 3.5 0 0 0-7 0v3L3 12Zm3 2a2.2 2.2 0 0 0 4 0",
  teams: "M9 12.5v-1a2 2 0 0 0-2-2H4a2 2 0 0 0-2 2v1m9-3h1a2 2 0 0 1 2 2v1M8 5.5a2.5 2.5 0 1 1-5 0 2.5 2.5 0 0 1 5 0zm2.5-2.1a2 2 0 0 1 0 4",
  projects: "M2 5a1 1 0 0 1 1-1h4l1.5 1.5H13a1 1 0 0 1 1 1V12a1 1 0 0 1-1 1H3a1 1 0 0 1-1-1V5Z",
  overview: "M2.5 12.5h11M4.5 10V7.5m3.5 2.5V4m3.5 6V6",
  trace: "M2 8h3l2-4 2 8 2-4h3",
  schedule: "M13.5 8a5.5 5.5 0 1 1-11 0 5.5 5.5 0 0 1 11 0ZM8 5v3l2 1.5",
  usage: "M2.5 12a5.5 5.5 0 1 1 11 0h-11ZM8 12l2.5-3.5",
  search: "M11 6.5a4.5 4.5 0 1 1-9 0 4.5 4.5 0 1 1 9 0ZM10 10l4 4",
  code: "M5 4.5 1.5 8 5 11.5M11 4.5 14.5 8 11 11.5M9 3 7 13",
  plus: "M8 3.5v9m-4.5-4.5h9",
  compose: "M8 2.5H4A1.5 1.5 0 0 0 2.5 4v8A1.5 1.5 0 0 0 4 13.5h8a1.5 1.5 0 0 0 1.5-1.5V8M6 10l.5-2.5 6-6 2 2-6 6Z",
  edit: "M2.5 13.5l.6-3 8.3-8.3 2.4 2.4-8.3 8.3ZM9.5 4.1l2.4 2.4",
  trash: "M2 4h12M6 4V2h4v2M4 4l.6 10h6.8L12 4M6.7 7v4M9.3 7v4",
  settings: "M6.5 1.5h3l.4 1.7 1.3.8 1.7-.5 1.5 2.6-1.3 1.2v1.4l1.3 1.2-1.5 2.6-1.7-.5-1.3.8-.4 1.7h-3l-.4-1.7-1.3-.8-1.7.5-1.5-2.6 1.3-1.2V7.3L1.6 6.1l1.5-2.6 1.7.5 1.3-.8ZM10.3 8a2.3 2.3 0 1 1-4.6 0 2.3 2.3 0 1 1 4.6 0",
  expand: "M4.5 10 8 6.5l3.5 3.5",
  collapse: "M4.5 6 8 9.5 11.5 6",
  sessions: "M3 4h10M3 8h10M3 12h7",
  logs: "M4 2.5h5l3 3v8H4zM9 2.5v3h3M6 8h4m-4 3h4",
  runtimes: "M2.5 3h11v7.5h-11zM8 10.5v2.5m-3 0h6",
  chat: "M2.5 4a1 1 0 0 1 1-1h9a1 1 0 0 1 1 1v6a1 1 0 0 1-1 1H7l-3 2.5V11h-.5a1 1 0 0 1-1-1V4Z",
  sidebar: "M2 3h12v10H2zm4 0v10",
  workspace: "M2 3h12v10H2zm8 0v10",
  capabilities: "M2.5 2.5h4v4h-4zm7 0h4v4h-4zm-7 7h4v4h-4zm7 0h4v4h-4z",
  agents: "M3 5h10v8H3zM8 5V2.5m-2.5 6h.1m4.8 0h.1M6 11h4",
  memory: "M8 2.5c3 0 5 1 5 2.5v6c0 1.5-2 2.5-5 2.5s-5-1-5-2.5V5c0-1.5 2-2.5 5-2.5ZM3 5c0 1.5 2 2.5 5 2.5s5-1 5-2.5M3 8c0 1.5 2 2.5 5 2.5s5-1 5-2.5",
  mode: "M2 5h3m3 0h6M2 11h6m3 0h3M5 5a1.5 1.5 0 1 0 3 0 1.5 1.5 0 1 0-3 0M8 11a1.5 1.5 0 1 0 3 0 1.5 1.5 0 1 0-3 0",
  galaxy: "M8 1.5 9.5 6.5 14.5 8 9.5 9.5 8 14.5 6.5 9.5 1.5 8 6.5 6.5 8 1.5Zm4.5 1v2m-1-1h2",
  terminal: "M2 3h12v10H2zm3 3 2 2-2 2m4 0h2",
  voice: "M6 4a2 2 0 0 1 4 0v4a2 2 0 0 1-4 0zm-2 4a4 4 0 1 0 8 0m-4 4v2m-2 0h4",
  more: "M4 8h.1m3.9 0h.1m3.9 0h.1",
  copy: "M6 5.5h7v8H6zM3 10.5v-8h7",
  download: "M8 2v8m-3-3 3 3 3-3M2.5 10.5v3h11v-3",
  queue: "M3 4h10M3 7h10M8 10v4m-2.5-2.5L8 14l2.5-2.5",
  forceInsert: "m8.5 2-5 7H7l-.5 5 6-7H9l.5-5Z",
  check: "m3.5 8 3 3 6-6",
  attach: "M11.5 5 6 10.5a1.45 1.45 0 0 1-2-2L9.5 3a2.5 2.5 0 0 1 3.5 3.5L6.7 12.8a3.4 3.4 0 0 1-4.8-4.8l5.3-5.3",
} as const;

export type WorkbenchIconName = keyof typeof paths;

export function WorkbenchIcon(props: {
  name: WorkbenchIconName;
  color?: "foreground" | "muted-foreground" | "primary-foreground" | "destructive";
  size?: 14 | 16;
}) {
  return <Canvas class={`${props.size === 14 ? "size-3.5" : "size-4"} shrink-0`} accessibilityElementsHidden draw={(context, size) => {
    context.clearRect(0, 0, size.width, size.height);
    context.save();
    context.scale(size.width / 16, size.height / 16);
    context.strokeStyle = token(props.color ?? "sidebar-foreground");
    context.lineWidth = 1.35;
    context.lineCap = "round";
    context.lineJoin = "round";
    context.stroke(new Path2D(paths[props.name]));
    context.restore();
  }} />;
}
