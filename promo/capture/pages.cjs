// The job history modal and the API docs page.
const puppeteer = require(process.env.TOOLS + "/node_modules/puppeteer-core");
const out = process.argv[2];
(async () => {
  const browser = await puppeteer.launch({
    executablePath: "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    headless: true,
    defaultViewport: { width: 1400, height: 1000, deviceScaleFactor: 2 },
  });
  const page = await browser.newPage();
  await page.goto("http://127.0.0.1:8765/visualizer?domain=orders", { waitUntil: "load", timeout: 60000 });
  await new Promise(r => setTimeout(r, 2500));
  const jobsBtn = await page.evaluateHandle(() => [...document.querySelectorAll("button")].find(b => b.textContent.trim().startsWith("Jobs") || b.textContent.includes("Jobs")));
  await jobsBtn.click();
  await new Promise(r => setTimeout(r, 2500));
  await page.screenshot({ path: out + "/jobs.png" });
  await page.goto("http://127.0.0.1:8765/docs", { waitUntil: "load", timeout: 60000 });
  await new Promise(r => setTimeout(r, 4000));
  await page.screenshot({ path: out + "/docs.png" });
  await browser.close();
})();
