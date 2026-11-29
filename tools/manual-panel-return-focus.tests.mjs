import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { createRequire } from 'node:module';
import { createServer } from 'vite';

// Usage: node tools/manual-panel-return-focus.tests.mjs <fresh-output-dir> <playwright-module-path>
const [outputArg, playwrightModule] = process.argv.slice(2);
assert(outputArg && path.isAbsolute(outputArg) && playwrightModule, 'absolute output directory and installed Playwright module required');
const output = path.resolve(outputArg), repo = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const relativeOutput = path.relative(repo, output);
assert(relativeOutput === '..' || relativeOutput.startsWith('..' + path.sep) || path.isAbsolute(relativeOutput), 'test output must be outside the repository');
await mkdir(output, { recursive: false });
const entry = path.join(output, 'fixture.tsx'), html = path.join(output, 'fixture.html');
const source = path.join(repo, 'src/ManualPanel.tsx').replaceAll('\\', '/');
await writeFile(entry, `
import React from 'react';
import {createRoot} from 'react-dom/client';
import ManualPanel from ${JSON.stringify(source)};
import ${JSON.stringify(path.join(repo, 'src/styles/globals.css').replaceAll('\\', '/'))};
const state=window.focusFixture={calls:[],forbidden:0,events:[],reject:null};
const forbidden=()=>{state.forbidden++;throw new Error('native/write action forbidden in fixture');};
const snapshot=(session='a'.repeat(32),phase='ready')=>({revision:session[0]==='a'?'1':'2',session_id:session,phase,hotkey:'ready',error:null});
const bridge={available:true,status:async()=>({revision:'1',state:'paused',services:{listener:'ready',worker:'not_started',storage:'ready',hotkey:'ready',target_observer:'not_started'},capture:{user_enabled:false,admission_open:false,policy_epoch:1},counters:{observed:'0',captured:'0',persisted:'0',ignored:'0',superseded:'0',failed:'0',overloaded:'0',cancelled:'0'},queue:{items:0,bytes:0},history:{items:0,payload_bytes:0,favorites:0,revision:'1'},data_dir:'synthetic',versions:{app:'0.1.0',schema:2,worker_protocol:1},last_paste:null}),list:async(request_id)=>({request_id,normalized_query:'',summaries:[],next_cursor:null}),getText:forbidden,copyText:forbidden,setEnabled:forbidden,subscribe:async()=>()=>{}};
let notify=()=>{};
const control={available:true,snapshot:async()=>snapshot(),ready:async(session)=>snapshot(session),subscribe:async(callback)=>{notify=callback;return()=>{};},open:forbidden,hide:forbidden,history:()=>bridge};
const readOnly={settings:{available:false,snapshot:forbidden,subscribe:forbidden,apply:forbidden},residency:{available:false,snapshot:forbidden,subscribe:forbidden,exit:forbidden,retrySaving:forbidden}};
state.replace=()=>notify(snapshot('b'.repeat(32),'waiting'));
for(const type of ['focusin','focusout'])document.addEventListener(type,event=>state.events.push({type,target:event.target.textContent==='返回原目标并验证'?'return':event.target.getAttribute?.('aria-label')==='搜索历史正文'?'search':'other',calls:state.calls.length}));
createRoot(document.getElementById('root')).render(<ManualPanel control={control} readOnly={readOnly} sessionCheck={session=>{state.calls.push(session);return new Promise((_resolve,reject)=>{state.reject=reject;});}}/>);
`, { flag: 'wx' });
await writeFile(html, `<div id="root"></div><script type="module" src="/@fs/${entry.replaceAll('\\', '/')}"></script>`, { flag: 'wx' });
const { chromium } = createRequire(import.meta.url)(playwrightModule);
let server, browser;
const results = [], errors = [];
try {
  server = await createServer({ configFile: path.join(repo, 'vite.config.ts'), configLoader: 'runner', root: repo,
    cacheDir: path.join(output, 'vite-cache'), resolve: { dedupe: ['react', 'react-dom'] },
    // Bundle React and its renderer together before the fixture is first loaded.
    optimizeDeps: { noDiscovery: true, include: ['react', 'react-dom/client', 'react/jsx-dev-runtime'] },
    server: { host: '127.0.0.1', port: 0, strictPort: true, open: false, hmr: false, fs: { allow: [repo, output] } } });
  await server.listen();
  const port = server.httpServer.address().port;
  browser = await chromium.launch({ headless: true });
  const context = await browser.newContext();
  const page = await context.newPage();
  page.on('pageerror', error => errors.push(error.message));
  async function reset() {
    await page.goto(`http://127.0.0.1:${port}/@fs/${html.replaceAll('\\', '/')}`, { waitUntil: 'commit' });
    const search = page.getByLabel('搜索历史正文');
    const alerts = page.getByRole('alert');
    const emptyHistory = page.getByText('暂无历史。开始收录后，在其他应用中复制内容。', { exact: true });
    await emptyHistory.or(alerts).first().waitFor();
    assert.deepEqual(await alerts.allTextContents(), [], 'history initialization must complete without errors');
    await search.focus();
    await page.evaluate(() => { window.focusFixture.events = []; });
    return { search, button: page.getByRole('button', { name: '返回原目标并验证' }) };
  }
  async function state() { return page.evaluate(() => window.focusFixture ? ({ calls: window.focusFixture.calls, forbidden: window.focusFixture.forbidden, events: window.focusFixture.events }) : ({ calls: [], forbidden: 0, events: [], fixtureMissing: true })); }
  async function check(name, run) {
    try { await run(); assert.equal((await state()).forbidden, 0); results.push({ name, passed: true }); }
    catch (error) { results.push({ name, passed: false, error: error.message, observed: await state() }); }
  }
  await check('synthetic click is refused without consuming the request', async () => {
    const { button } = await reset(); await button.evaluate(element => element.click());
    assert.equal((await state()).calls.length, 0);
    await button.click(); assert.equal((await state()).calls.length, 1);
  });
  await check('primary mouse activation keeps the existing editor focus and blocks repeats', async () => {
    const { search, button } = await reset(); await button.click();
    await page.waitForFunction(() => window.focusFixture.calls.length === 1);
    assert(await search.evaluate(element => element === document.activeElement), 'return click changed editor focus');
    assert.equal((await state()).events.filter(event => event.target === 'return').length, 0);
    const box = await button.boundingBox(); assert(box); await page.mouse.click(box.x + box.width / 2, box.y + box.height / 2);
    assert.equal((await state()).calls.length, 1);
  });
  for (const key of ['Enter', 'Space']) await check(`${key} activation keeps focused button mounted and blocks repeats`, async () => {
    const { button } = await reset(); await button.focus(); await page.keyboard.press(key);
    await page.waitForFunction(() => window.focusFixture.calls.length === 1);
    assert(await button.evaluate(element => element === document.activeElement), 'pending request blurred the return button');
    assert.equal(await button.getAttribute('aria-disabled'), 'true'); assert.equal(await button.evaluate(element => element.disabled), false);
    await page.keyboard.press(key); assert.equal((await state()).calls.length, 1);
  });
  await check('failed return stays consumed without moving focus', async () => {
    const { button } = await reset(); await button.focus(); await page.keyboard.press('Enter');
    await page.evaluate(() => window.focusFixture.reject(new Error('synthetic refusal')));
    await page.getByRole('alert').filter({
      hasText: /^本轮验证未确认，请回到聊天，不要重试。$/,
    }).waitFor();
    await page.keyboard.press('Enter');
    assert.equal((await state()).calls.length, 1); assert(await button.evaluate(element => element === document.activeElement));
  });
  await check('new session has its own one-shot return latch', async () => {
    const { button } = await reset(); await button.click();
    await page.evaluate(() => window.focusFixture.replace());
    await page.waitForFunction(() => document.querySelector('button')?.getAttribute('aria-disabled') !== 'true');
    await page.getByRole('button', { name: '返回原目标并验证' }).click();
    assert.deepEqual((await state()).calls, ['a'.repeat(32), 'b'.repeat(32)]);
  });
  assert.equal(errors.length, 0, errors.join('\n'));
} finally {
  await browser?.close(); await server?.close();
  await writeFile(path.join(output, 'RESULTS.json'), JSON.stringify({ passed: results.length === 6 && results.every(result => result.passed) && !errors.length, headless: true, native: false, results, errors }, null, 2), { flag: 'wx' });
}
assert.equal(results.length, 6);
assert(results.every(result => result.passed), results.filter(result => !result.passed).map(result => result.name + ': ' + result.error).join('\n'));
console.log('PASS 6 headless manual-return focus cases');
