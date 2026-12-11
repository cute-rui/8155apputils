// Headless JNI may fail. The status page must still render a line.
import { expect, open, test } from "nsh/test";

test("opens status and refreshes", async () => {
  const app = await open("./App.tsx");
  expect(app.texts()).toContain("车机助手");
  await app.press("状态");
  await app.press("刷新");
  const blob = app.texts().join("\n");
  const shown = /memory|存储|error|MiB|读不到|不可用/.test(blob);
  if (!shown) {
    throw new Error(blob);
  }
});
