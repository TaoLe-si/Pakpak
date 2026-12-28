import assert from "node:assert/strict";
import test from "node:test";
import { TaskList, statusTask } from "../src/tasks.ts";
import { summarizeSelection } from "../src/selection.ts";
import { dragOutcome, needsPassword, openForExtraction } from "../src/archiveFlow.ts";

test("drag cancellation and unknown outcomes never report a completed copy", () => {
  assert.equal(dragOutcome("Cancel", false), "cancel");
  assert.equal(dragOutcome("Dropped", false), "dropped");
  assert.equal(dragOutcome("OffscreenStaged:stage", true), "staged");
  assert.throws(() => dragOutcome("OffscreenStaged:stage", false));
  assert.throws(() => dragOutcome("OffscreenStaged:", true));
  assert.throws(() => dragOutcome("", false));
});

test("quick extraction retries wrong passwords and stops immediately on cancellation", async () => {
  const attempts = [];
  const open = async (pwd) => {
    attempts.push(pwd);
    if (pwd === "right") return "session";
    throw { code: pwd ? "BAD_PASSWORD_OR_CORRUPT" : "PASSWORD_REQUIRED" };
  };
  const result = await openForExtraction(open, async (retry) => retry ? "right" : "wrong");
  assert.deepEqual(attempts, [null, "wrong", "right"]);
  assert.deepEqual(result, { view: "session", pwd: "right" });
  assert.equal(await openForExtraction(open, async () => null), null);
  assert.deepEqual(attempts, [null, "wrong", "right", null]);
});

test("unencrypted integrity errors do not request a password", async () => {
  for (const code of ["CHECKSUM_MISMATCH", "BAD_PASSWORD_OR_CORRUPT", "CHECKSUM_OR_PASSWORD"]) {
    assert.equal(needsPassword(code, true), true);
    await assert.rejects(openForExtraction(async () => { throw { code }; }, async () => {
      assert.fail("unexpected prompt");
    }), { code });
  }
  assert.equal(needsPassword("DISK_SPACE", true), false);
  assert.equal(needsPassword("FILE_IN_USE", true), false);
});

test("compression defaults avoid their own source and preserve compound extensions", async () => {
  const { createServer } = await import("vite");
  const server = await createServer({
    configFile: false,
    server: { middlewareMode: true, hmr: false, watch: null },
    optimizeDeps: { noDiscovery: true },
  });
  // Loading the modal module registers the Escape listener. No DOM is
  // required to exercise its output path helpers.
  globalThis.document = { addEventListener() {} };
  try {
    const { defaultCompressOutputPath: out, replaceArchiveExtension: ext } =
      await server.ssrLoadModule("/src/modals.ts");
    const dir = "E:\\docs";
    assert.equal(out(dir, ["E:/DOCS/archive.zip"], { ext: "zip" }), "E:\\docs\\archive (1).zip");
    assert.equal(out(dir, ["E:\\docs\\资料.tar.gz"], { ext: "tar.gz" }), "E:\\docs\\资料 (1).tar.gz");
    assert.equal(out(dir, ["E:\\docs\\foo.zip"], { ext: "7z" }), "E:\\docs\\foo.7z");
    assert.equal(ext("E:\\docs\\foo.tar.gz", "tar.bz2"), "E:\\docs\\foo.tar.bz2");
  } finally {
    delete globalThis.document;
    await server.close();
  }
});

test("folder totals include nested files once and respect the current folder boundary", () => {
  const entries = [
    { path: "a", isDir: true, size: 0 },
    { path: "a/one.txt", size: 12, encrypted: false },
    { path: "a/sub/two.txt", size: 32, encrypted: true },
    { path: "abc/three.txt", size: 5, encrypted: false },
  ];
  const folder = { bytes: 44, files: 2, encrypted: true };
  assert.deepEqual(summarizeSelection(entries, new Set(["a", "a/sub/two.txt"])), folder);
  assert.deepEqual(summarizeSelection(entries, new Set(), "a"), folder);
  assert.deepEqual(summarizeSelection(entries, new Set(["a/one.txt"])), { bytes: 12, files: 1, encrypted: false });
  assert.deepEqual(summarizeSelection(entries, new Set()), { bytes: 49, files: 3, encrypted: true });
});

const makeTasks = () => new TaskList(() => {});
const update = (taskId, done = false) => ({
  taskId, phase: "extract", done, success: false, processed: 23, total: 100,
  currentFile: "doc.txt", percent: 23, speedBps: 10, message: "", outputPath: "",
});

test("a failed attempt does not expire the card during password entry or retry", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const tasks = makeTasks();
  tasks.start("id", "解压", "extract");
  tasks.progress(update("id", true));
  t.mock.timers.tick(20000);
  assert.equal(tasks.visible().length, 1);
  tasks.start("id", "解压", "extract");
  tasks.progress(update("id"));
  tasks.progress(update("id", true));
  assert.equal(statusTask(tasks.visible()).last.percent, 23);
  tasks.finish("id", true, "解压完成", "output");
  tasks.progress(update("id"));
  assert.equal(statusTask(tasks.visible()), undefined);
  assert.equal(tasks.visible()[0].last.outputPath, "output");
  t.mock.timers.tick(8000);
  tasks.progress(update("id"));
  assert.deepEqual(tasks.visible(), []);
});

test("early failures end a task even without progress events and retries replace timers", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const tasks = makeTasks();
  tasks.start("a", "ZIP", "compress");
  tasks.finish("a", false, "源文件不存在");
  assert.equal(statusTask(tasks.visible()), undefined);
  assert.equal(tasks.visible()[0].last.message, "源文件不存在");
  tasks.start("a", "ZIP", "compress");
  t.mock.timers.tick(15000);
  assert.equal(statusTask(tasks.visible()).id, "a");
  tasks.finish("a", false, "再次失败");
  t.mock.timers.tick(15000);
  assert.deepEqual(tasks.visible(), []);
});

test("card and status bar share one cancellation request across progress events", async () => {
  const tasks = makeTasks();
  tasks.start("a", "解压", "extract");
  const seen = [];
  const request = async (id) => { seen.push(id); return true; };
  const first = tasks.cancel("a", request);
  tasks.progress(update("a"));
  await tasks.cancel(statusTask(tasks.visible()).id, request);
  await first;
  assert.deepEqual(seen, ["a"]);
  assert.equal(tasks.visible()[0].cancelling, true);
  tasks.dismiss("a");
  await tasks.cancel("a", request);
  assert.deepEqual(seen, ["a"]);
});

test("a rejected cancellation allows another attempt", async () => {
  const tasks = makeTasks();
  tasks.start("a", "完整性测试", "test");
  await tasks.cancel("a", async () => false);
  assert.equal(tasks.visible()[0].cancelling, false);
  await assert.rejects(tasks.cancel("a", async () => { throw new Error("IPC"); }), /IPC/);
  assert.equal(tasks.visible()[0].cancelling, false);
});

test("completed tasks never permanently evict running tasks or take status priority", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const tasks = makeTasks();
  tasks.start("extract", "解压", "extract");
  for (let i = 0; i < 5; i++) {
    tasks.start(String(i), "压缩", "compress");
    tasks.finish(String(i), true, "压缩完成");
  }
  tasks.start("test", "测试", "test");
  assert.equal(tasks.visible().length, 4);
  assert.equal(statusTask(tasks.visible()).id, "extract");
  tasks.finish("extract", true, "解压完成");
  t.mock.timers.tick(8000);
  assert.deepEqual(tasks.visible().map((t) => t.id), ["test"]);
});
