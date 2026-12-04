import { colorScheme } from "nsh";

const chrome = {
  background: 0xf3f3f3,
  sidebar: 0xf5f7f9,
  divider: 0xebedf0,
};

function color(value: number): string {
  return `#${value.toString(16).padStart(6, "0")}`;
}

const lightWorkbench = {
  chrome,
  background: { backgroundColor: color(chrome.background) },
  sidebar: { backgroundColor: color(chrome.sidebar), borderRightColor: color(chrome.divider) },
  composer: { backgroundColor: "#f9fbfd" },
};

export function workbenchPalette() {
  return colorScheme() === "light" ? lightWorkbench : undefined;
}
