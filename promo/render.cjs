// Renders video.html (or the page PAGE names): `node render.cjs stills OUT_DIR t1,t2,...` saves PNG stills;
// `node render.cjs video OUT.mp4 [fps]` renders every frame into an H.264 MP4.
// TOOLS names a folder whose node_modules has puppeteer-core and ffmpeg-static.
const path = require("path");
const { spawn } = require("child_process");
const puppeteer = require(process.env.TOOLS + "/node_modules/puppeteer-core");
const ffmpeg = require(process.env.TOOLS + "/node_modules/ffmpeg-static");
const [mode, out, arg] = process.argv.slice(2);

(async () => {
  const browser = await puppeteer.launch({
    executablePath: "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    headless: true,
    defaultViewport: { width: 1080, height: 1920, deviceScaleFactor: 1 },
  });
  const page = await browser.newPage();
  await page.goto("file://" + path.join(__dirname, process.env.PAGE || "video.html"), { waitUntil: "load" });
  await page.evaluate(() => document.fonts.ready);
  const duration = await page.evaluate(() => window.DURATION);

  if (mode === "stills") {
    require("fs").mkdirSync(out, { recursive: true });
    for (const t of arg.split(",").map(Number)) {
      await page.evaluate(t => window.renderAt(t), t);
      await page.screenshot({ path: path.join(out, `t${String(t).padStart(5, "0")}.png`) });
    }
  } else {
    const fps = Number(arg || 30);
    const frames = Math.round(duration * fps);
    // Encode to a .part file and rename it at the end, so the last finished
    // video stays playable while a new one renders.
    const part = out.replace(/(\.mp4)?$/, ".part.mp4");
    const enc = spawn(ffmpeg, [
      "-y", "-loglevel", "error", "-f", "image2pipe", "-framerate", String(fps), "-i", "-",
      "-c:v", "libx264", "-preset", "slow", "-crf", "18", "-pix_fmt", "yuv420p",
      "-movflags", "+faststart", part,
    ], { stdio: ["pipe", "inherit", "inherit"] });
    for (let i = 0; i < frames; i++) {
      await page.evaluate(t => window.renderAt(t), i / fps);
      const png = await page.screenshot({ type: "png" });
      if (!enc.stdin.write(png)) await new Promise(r => enc.stdin.once("drain", r));
      if (i % (fps * 5) === 0) process.stderr.write(`frame ${i}/${frames}\n`);
    }
    enc.stdin.end();
    await new Promise((resolve, reject) => enc.on("close", c => c === 0 ? resolve() : reject(new Error("ffmpeg exited " + c))));
    require("fs").renameSync(part, out);
  }
  await browser.close();
})().catch(e => { console.error(e); process.exit(1); });
