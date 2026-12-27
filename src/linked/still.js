// The picture of one frame from a Remotion project, quickly and again and again: one bundle and one browser stay open.
// Uses the project's own @remotion packages. Asks come in on stdin as lines of JSON {changed, frame, out}; an answer is
// one line, "tcpro-still ok" or "tcpro-still no <why>". Ends when stdin does.
console.log = console.info = console.error;
const {createRequire} = require('module');
const path = require('path');
const [dir, entry, id, gl, chrome] = process.argv.slice(1);
const at = createRequire(path.join(dir, 'package.json'));
const need = (name) => {
  try { return at(name); } catch { return createRequire(at.resolve('@remotion/cli/package.json'))(name); }
};
const {bundle} = need('@remotion/bundler');
const {openBrowser, selectComposition, renderStill} = need('@remotion/renderer');
const browserExecutable = chrome || null;
const chromiumOptions = gl ? {gl} : {};
let site = null, browser = null, composition = null;

async function still({changed, frame, out}) {
  browser ??= openBrowser('chrome', {browserExecutable, chromiumOptions, logLevel: 'error'});
  const puppeteerInstance = await browser;
  const more = {puppeteerInstance, browserExecutable, chromiumOptions, logLevel: 'error'};
  if (changed || !site) {
    site = await bundle({entryPoint: path.join(dir, entry), outDir: path.join(dir, '.still'), rootDir: dir, onProgress: () => {}});
    composition = await selectComposition({serveUrl: site, id, inputProps: {}, ...more});
  }
  await renderStill({serveUrl: site, composition, frame: Math.min(frame, composition.durationInFrames - 1), output: out, imageFormat: 'png', overwrite: true, inputProps: {}, ...more});
}

let work = Promise.resolve();
require('readline').createInterface({input: process.stdin}).on('line', (line) => {
  work = work.then(() => still(JSON.parse(line))).then(() => process.stdout.write('tcpro-still ok\n'), (e) => process.stdout.write('tcpro-still no ' + String(e && e.message || e).split('\n')[0].slice(0, 300) + '\n'));
}).on('close', async () => {
  try { await (await browser)?.close({silent: true}); } catch {}
  process.exit(0);
});
