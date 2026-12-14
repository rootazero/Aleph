import { expect, test } from "nsh/test";
import { directoryPath, parseDirectoryCommand } from "./directory";

test("desktop composer directory recognizes only standalone cwd commands", () => {
  expect(parseDirectoryCommand(" /CWD ")).toBe("");
  expect(parseDirectoryCommand("/cwd --reset")).toBe("--reset");
  expect(parseDirectoryCommand("/cwdSettings")).toBe(null);
  expect(parseDirectoryCommand("Explain /cwd /tmp")).toBe(null);
  expect(parseDirectoryCommand("/cwd    /one two ")).toBe("/one two");
});

test("desktop composer directory passes absolute Core-host paths unchanged", () => {
  expect(directoryPath('"/a/中文 b"')).toBe("/a/中文 b");
  expect(directoryPath("'/a/$MY_DIR `literal` '")).toBe("/a/$MY_DIR `literal` ");
  expect(directoryPath("D:\\users\\ABC Def")).toBe("D:\\users\\ABC Def");
  expect(directoryPath("\\\\server\\share\\a")).toBe("\\\\server\\share\\a");
  for (const path of ["/bad\nline", "/bad\r", "\t/a", "./relative", "'", '"/unclosed', "/unclosed'", "C:work", "~/folder"]) {
    expect(directoryPath(path)).toBe(null);
  }
});
