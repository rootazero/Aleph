import "nsh";

// Runtime tokens supplied by shared/ui_logic's appearance preferences.
declare module "nsh" {
  interface Tokens {
    "tr-diff-add": string;
    "tr-diff-add-bg": string;
    "tr-diff-del": string;
    "tr-diff-del-bg": string;
    "tr-diff-ctx": string;
    "tr-diff-gutter": string;
    "tr-tool-pending": string;
    "tr-tool-running": string;
    "tr-tool-ok": string;
    "tr-tool-err": string;
  }
}
