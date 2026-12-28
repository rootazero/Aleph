// Minimum column widths with room for the other controls at their icon size.
const labelWidths = { tier: 344, model: 400, mode: 472, directory: 560, reasoning: 608 };

export function chatToolDisplay(tool: keyof typeof labelWidths, width: number, fontFactor: number): "label" | "icon" {
  return width < labelWidths[tool] * fontFactor ? "icon" : "label";
}

export function chatColumnWidth(width: number): number {
  return Math.min(850, Math.max(0.8 * width, Math.min(width - 40, 0.6 * width + 160)));
}
