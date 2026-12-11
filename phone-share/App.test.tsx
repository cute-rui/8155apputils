import { expect, open, test } from "nsh/test";

test("shares a picked file", async () => {
  const app = await open("./App.tsx");
  app.onPick(() => [{ name: "note.txt", type: "text/plain", data: new TextEncoder().encode("hello") }]);
  await app.press("选择要传的文件");
  await app.waitFor("note.txt");
  expect(app.texts()).toContain("note.txt");
  await app.press("开始共享");
  expect(app.texts().some((text) => text.includes("http://") || text.includes("已经监听"))).toBe(true);
  await app.press("停止共享");
});
