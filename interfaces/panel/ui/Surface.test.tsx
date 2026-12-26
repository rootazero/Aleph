import { expect, test } from "nsh/test";
import { resolvePanelGround } from "../shell/windowBackground";

test("only the active default desktop altitude exposes a matching window background", () => {
  const defaults = { light: "cloudLine", dark: "andromeda" } as const;
  const customLight = { ...defaults, light: "sunrise" } as const;
  const customDark = { ...defaults, dark: "lowOrbit" } as const;
  for (const os of ["macos", "windows", "linux"] as const) {
    expect(resolvePanelGround(os, "light", defaults, "light")).toBe("window");
    expect(resolvePanelGround(os, "dark", defaults, "dark")).toBe("window");
    expect(resolvePanelGround(os, "light", defaults, "dark")).toBe("background");
    expect(resolvePanelGround(os, "dark", defaults, "light")).toBe("background");
    expect(resolvePanelGround(os, "light", defaults, null)).toBe("background");
    expect(resolvePanelGround(os, "dark", defaults, null)).toBe("background");
    expect(resolvePanelGround(os, "light", customLight, "light")).toBe("altitude");
    expect(resolvePanelGround(os, "light", customLight, "dark")).toBe("altitude");
    expect(resolvePanelGround(os, "dark", customLight, "dark")).toBe("window");
    expect(resolvePanelGround(os, "dark", customDark, "dark")).toBe("altitude");
    expect(resolvePanelGround(os, "light", customDark, "light")).toBe("window");
    expect(resolvePanelGround(os, "light", null, null)).toBe("altitude");
  }
  for (const os of ["web", "ios", "android"] as const) {
    expect(resolvePanelGround(os, "light", defaults, "light")).toBe("altitude");
    expect(resolvePanelGround(os, "light", defaults, null)).toBe("altitude");
    expect(resolvePanelGround(os, "dark", defaults, null)).toBe("altitude");
  }
});
