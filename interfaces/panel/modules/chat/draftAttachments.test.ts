import { expect, test } from "nsh/test";
import type { PickedFile } from "nsh";
import { createDraftAttachments } from "./draftAttachments";

test("refusal restoration keeps an active attachment chooser and its returned file", async () => {
  let finish!: (files: PickedFile[]) => void;
  const held = new Promise<PickedFile[]>((resolve) => { finish = resolve; });
  const beta = createDraftAttachments(() => true, () => held);
  const choosing = beta.choose();
  const restored = { id: 100, file: { name: "restored.txt", size: 1, type: "text/plain" } as File };
  beta.restoreSubmitted([restored]);
  expect(beta.picking()).toBe(true);
  finish([{ file: { name: "beta.txt", size: 1, type: "text/plain" } as File, name: "beta.txt", type: "text/plain", status: "read", size: 1 }]);
  await choosing;
  expect(beta.files().map((entry) => "file" in entry ? entry.file.name : "capture")).toEqual(["restored.txt", "beta.txt"]);
});

test("composer transfer forwards a pending chooser without writing the cleared source", async () => {
  let finish!: (files: PickedFile[]) => void;
  const held = new Promise<PickedFile[]>((resolve) => { finish = resolve; });
  let active = true;
  const composer = createDraftAttachments(() => active, () => held);
  const choosing = composer.choose();
  let received: string[] = [];
  composer.transfer((files) => { received = files.map((entry) => "file" in entry ? entry.file.name : "capture"); });
  active = false;
  finish([{ file: { name: "pending.txt", size: 1, type: "text/plain" } as File, name: "pending.txt", type: "text/plain", status: "read", size: 1 }]);
  await choosing;
  expect(received).toEqual(["pending.txt"]);
  expect(composer.files()).toEqual([]);
});
