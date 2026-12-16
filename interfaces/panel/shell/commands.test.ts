import type { KeyEvent } from "nsh";
import { expect, test } from "nsh/test";
import { recordedChord } from "./commands";

const pressed: KeyEvent = {
  key: "k",
  code: "KeyK",
  modifiers: { control: true, alt: false, shift: false, platform: false, altGraph: false },
  repeat: false,
  timestamp: 0,
  cancelled: false,
  isComposing: false,
  defaultPrevented: true,
};

test("recording ignores auto-repeat, modifier-only keys and AltGr input", () => {
  expect(recordedChord(pressed, false)).toBe("mod+k");
  expect(recordedChord({ ...pressed, repeat: true }, false)).toBeNull();
  expect(recordedChord({ ...pressed, key: "Control", code: "ControlLeft" }, false)).toBeNull();
  expect(recordedChord({ ...pressed, modifiers: { ...pressed.modifiers, alt: true, altGraph: true } }, false)).toBeNull();
});

test("recording uses the platform primary modifier and maps named keys", () => {
  const appleArrow = {
    ...pressed,
    key: "ArrowLeft",
    code: "ArrowLeft",
    modifiers: { ...pressed.modifiers, control: false, platform: true },
  };
  expect(recordedChord(appleArrow, true)).toBe("mod+left");
  expect(recordedChord(pressed, true)).toBe("ctrl+k");
});
