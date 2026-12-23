export function chatColumnWidth(width: number): number {
  return Math.min(850, Math.max(0.8 * width, Math.min(width - 40, 0.6 * width + 160)));
}
