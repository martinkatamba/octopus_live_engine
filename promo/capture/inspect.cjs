// Opens a job, clicks a node, and saves the page with its step inspector.
const puppeteer = require(process.env.TOOLS + "/node_modules/puppeteer-core");
const [jobId, nodeId, out] = process.argv.slice(2);

// Only the diagram (and the inspector) in the shot: hide the overview tile, the
// execution banner and the zoom controls.
async function clean(page) {
  await page.evaluate(() => {
    for (const id of ["workflowTile", "executionBanner"]) { const e = document.getElementById(id); if (e) e.style.display = "none"; }
    const zoom = [...document.querySelectorAll("button")].find(b => b.textContent.includes("Zoom In"));
    if (zoom) { let p = zoom.parentElement; while (p && p.parentElement && getComputedStyle(p).position === "static") p = p.parentElement; if (p) p.style.display = "none"; }
  });
}
(async () => {
  const browser = await puppeteer.launch({
    executablePath: "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    headless: true,
    defaultViewport: { width: 1400, height: 1000, deviceScaleFactor: 2 },
  });
  const page = await browser.newPage();
  await page.goto(`${process.env.BASE || "http://127.0.0.1:8765"}/visualizer?domain=${process.env.DOMAIN || "orders"}${jobId === "-" ? "" : "&job_id=" + jobId}`, { waitUntil: "load", timeout: 60000 });
  await new Promise(r => setTimeout(r, 2000));
  const box = await page.evaluate(id => { const b = document.querySelector(`[data-cell-id="${id}"]`).getBoundingClientRect(); return [b.x + b.width / 2, b.y + b.height / 2]; }, nodeId);
  await page.mouse.click(box[0], box[1]);
  await new Promise(r => setTimeout(r, 4500));
  await clean(page);
  await page.screenshot({ path: out });
  const insp = await page.evaluate(() => { const e = document.getElementById("inspector"); const b = e.getBoundingClientRect(); return [Math.round(b.x), Math.round(b.y), Math.round(b.width), Math.round(b.height), getComputedStyle(e).display]; });
  console.log(JSON.stringify(insp));
  await browser.close();
})();
