// Renders each scene in scenes.html to docs/img/readme/<id>.webp at 2x.
// Needs Node 22+ and Chrome; set CHROME to use another Chromium build.
import { spawn } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const page = new URL("scenes.html", import.meta.url);
const out = fileURLToPath(new URL("../../docs/img/readme/", import.meta.url));
// The lockup is the canonical home of the brand typeface, so borrow it from there.
const lockup = readFileSync(new URL("../lockup.svg", import.meta.url), "utf8");
const fontFace = lockup.match(/@font-face\{.*?\}/s)[0];
const chrome = process.env.CHROME ?? "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
const profile = mkdtempSync(join(tmpdir(), "readme-scenes-"));

const child = spawn(chrome, ["--headless=new", "--remote-debugging-port=0", "--no-first-run",
  "--allow-file-access-from-files", `--user-data-dir=${profile}`, "about:blank"],
  { stdio: ["ignore", "ignore", "pipe"] });
try {
  const browserUrl = await new Promise((resolve, reject) => {
    let log = "";
    child.stderr.on("data", (data) => {
      log += data;
      const match = log.match(/DevTools listening on (ws:\S+)/);
      if (match) resolve(match[1]);
    });
    child.on("error", reject);
    child.on("exit", () => reject(new Error(`Chrome exited early:\n${log}`)));
  });
  const socket = new WebSocket(browserUrl);
  await new Promise((resolve, reject) => { socket.onopen = resolve; socket.onerror = reject; });
  let next = 0;
  const waiting = new Map();
  socket.onmessage = ({ data }) => {
    const { id, result, error } = JSON.parse(data);
    if (!waiting.has(id)) return;
    const { resolve, reject } = waiting.get(id);
    waiting.delete(id);
    error ? reject(new Error(error.message)) : resolve(result);
  };
  let sessionId;
  const send = (method, params = {}) => new Promise((resolve, reject) => {
    waiting.set(++next, { resolve, reject });
    socket.send(JSON.stringify({ id: next, method, params, sessionId }));
  });
  const { targetId } = await send("Target.createTarget", { url: page.href });
  ({ sessionId } = await send("Target.attachToTarget", { targetId, flatten: true }));
  await send("Emulation.setDeviceMetricsOverride",
    { width: 1280, height: 900, deviceScaleFactor: 2, mobile: false });
  await send("Emulation.setEmulatedMedia",
    { features: [{ name: "prefers-color-scheme", value: "dark" }] });
  await send("Emulation.setDefaultBackgroundColorOverride", { color: { r: 0, g: 0, b: 0, a: 0 } });
  const { result, exceptionDetails } = await send("Runtime.evaluate", {
    awaitPromise: true, returnByValue: true,
    expression: `(async () => {
      if (document.readyState !== "complete") await new Promise((r) => addEventListener("load", r));
      const style = document.createElement("style");
      style.textContent = ${JSON.stringify(fontFace)};
      document.head.append(style);
      await document.fonts.load("700 62px JBM");
      await Promise.all([...document.images].map((image) => image.decode()));
      return [...document.querySelectorAll(".scene")].map((scene) => {
        const { x, y, width, height } = scene.getBoundingClientRect();
        return { id: scene.id, clip: { x, y: y + scrollY, width, height, scale: 1 } };
      });
    })()` });
  if (exceptionDetails) throw new Error(exceptionDetails.exception.description);
  for (const { id, clip } of result.value) {
    const { data } = await send("Page.captureScreenshot",
      { format: "webp", quality: 88, clip, captureBeyondViewport: true });
    writeFileSync(join(out, `${id}.webp`), Buffer.from(data, "base64"));
    console.log(`docs/img/readme/${id}.webp`);
  }
  socket.close();
} finally {
  const gone = new Promise((resolve) => child.on("close", resolve));
  if (child.exitCode === null && child.kill()) await gone;
  rmSync(profile, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
}
