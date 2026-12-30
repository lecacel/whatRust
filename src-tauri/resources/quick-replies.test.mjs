// Run with: node src-tauri/resources/quick-replies.test.mjs
// (or node --test src-tauri/resources/quick-replies.test.mjs)
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { runInNewContext } from 'node:vm';
import { test } from 'node:test';

const source = readFileSync(new URL('./quick-replies.js', import.meta.url), 'utf8');

const TEMPLATES = [
  { shortcut: 'laporan', body: 'Laporan {tanggal} jam {jam}\nBaris kedua {nama}' },
  { shortcut: 'cutoff', body: 'Cut-off malam ini' },
  { shortcut: 'tunggu', body: 'Mohon tunggu, laporan sedang dibuat' },
  { shortcut: 'selesai', body: 'Sudah selesai' },
];

// Minimal DOM: enough for quick-replies.js to register listeners, build its
// shadow panel and replace a token in a fake composer. Not a WhatsApp DOM.
function node(tag) {
  return {
    tag, nodeName: String(tag).toUpperCase(), nodeType: 1,
    children: [], childNodes: [], attrs: {}, style: {}, textContent: '',
    isConnected: true, removed: false, listeners: {},
    setAttribute(k, v) { this.attrs[k] = String(v); },
    getAttribute(k) { return k in this.attrs ? this.attrs[k] : null; },
    append(...c) { this.children.push(...c); this.childNodes.push(...c); },
    appendChild(c) { this.append(c); return c; },
    replaceChildren(...c) { this.children = [...c]; this.childNodes = [...c]; },
    addEventListener(ev, fn) { (this.listeners[ev] ||= []).push(fn); },
    attachShadow() { this.shadow = node('#shadow'); return this.shadow; },
    remove() { this.removed = true; this.isConnected = false; },
    focus() { this.focused = true; },
    contains() { return true; },
    closest() { return this; },
    getBoundingClientRect() { return { left: 100, top: 600, width: 640 }; },
    dispatchEvent() { return true; },
  };
}

function harness({ lang = 'id', invokeResult = TEMPLATES } = {}) {
  const docListeners = {}, winListeners = {};
  const calls = { invoke: [], exec: [] };
  const text = { nodeType: 3, nodeName: '#text', textContent: '', childNodes: [] };
  const box = node('div');
  box.isContentEditable = true;
  box.childNodes = [text];
  box.closest = () => box; // composer selector and footer both resolve here
  const selection = {
    rangeCount: 1, anchorNode: text, anchorOffset: 0, range: null,
    removeAllRanges() { this.range = null; },
    addRange(r) { this.range = r; },
    getRangeAt() { return { cloneRange: () => ({ selectNodeContents() {}, setEnd() {}, toString: () => '' }) }; },
  };
  const document = {
    documentElement: node('html'), body: node('body'), activeElement: box,
    createElement: node,
    addEventListener(ev, fn) { (docListeners[ev] ||= []).push(fn); },
    createRange: () => ({
      setStart(n, o) { this.start = [n, o]; },
      setEnd(n, o) { this.end = [n, o]; },
    }),
    execCommand(cmd, _ui, value) { calls.exec.push([cmd, value]); return true; },
  };
  const window = {
    location: { origin: 'https://web.whatsapp.com' },
    __WR_LANG: lang, innerWidth: 1280, innerHeight: 800,
    addEventListener(ev, fn) { (winListeners[ev] ||= []).push(fn); },
    getSelection: () => selection,
    __TAURI__: { core: { invoke(cmd) { calls.invoke.push(cmd); return Promise.resolve(invokeResult); } } },
  };
  runInNewContext(source, { window, document, console });
  const fire = (type, event) => (docListeners[type] || []).forEach(fn => fn(event));
  const type = (value) => {
    text.textContent = value;
    selection.anchorOffset = value.length;
    fire('input', { target: box, isComposing: false });
  };
  const key = (k, extra = {}) => {
    const event = {
      key: k, target: box, prevented: false, stopped: false,
      preventDefault() { this.prevented = true; },
      stopPropagation() { this.stopped = true; },
      stopImmediatePropagation() { this.stopped = true; },
      ...extra,
    };
    fire('keydown', event);
    return event;
  };
  const host = () => document.body.children[document.body.children.length - 1];
  return { window, document, box, text, selection, calls, fire, type, key, host };
}

const tick = () => new Promise(r => setImmediate(r));

test('filterTemplates ranks shortcut-prefix, then substring, then body', () => {
  const { window } = harness();
  const { filterTemplates } = window.__whatrustQuickRepliesTest;
  const list = [
    { shortcut: 'tunggu', body: 'laporan dibuat' },
    { shortcut: 'pelaporan', body: 'x' },
    { shortcut: 'laporan', body: 'x' },
    { shortcut: 'selesai', body: 'x' },
  ];
  const names = q => Array.from(filterTemplates(list, q), r => r.shortcut);
  assert.deepEqual(names('LAPOR'), ['laporan', 'pelaporan', 'tunggu']);
  assert.deepEqual(names(''), ['tunggu', 'pelaporan', 'laporan', 'selesai']);
  assert.deepEqual(names('zzz'), []);
});

test('expandVariables fills {tanggal} and {jam}, leaves unknown braces', () => {
  const { window } = harness();
  const { expandVariables } = window.__whatrustQuickRepliesTest;
  const at = new Date(2026, 11, 30, 3, 5); // local time, like the page
  assert.equal(
    expandVariables('Laporan {tanggal} jam {jam} untuk {nama}', at),
    'Laporan 30 Desember 2026 jam 03:05 untuk {nama}');
  assert.equal(expandVariables('tanpa variabel', at), 'tanpa variabel');
});

test('detectToken only fires at a word start, ending at the caret', () => {
  const { window } = harness();
  const { detectToken } = window.__whatrustQuickRepliesTest;
  // Spread into this realm: vm objects fail deepStrictEqual prototype checks.
  const tok = s => { const t = detectToken(s); return t && { ...t }; };
  assert.deepEqual(tok('/'), { query: '', start: 0, length: 1 });
  assert.deepEqual(tok('/laporan'), { query: 'laporan', start: 0, length: 8 });
  assert.deepEqual(tok('halo /cut'), { query: 'cut', start: 5, length: 4 });
  assert.deepEqual(tok('baris\n/tunggu'), { query: 'tunggu', start: 6, length: 7 });
  assert.equal(tok('30/12'), null);
  assert.equal(tok('https://contoh'), null);
  assert.equal(tok('/laporan '), null);
  assert.equal(tok('halo'), null);
});

test('sanitize strips the slash and drops malformed entries', () => {
  const { window } = harness();
  const { sanitize } = window.__whatrustQuickRepliesTest;
  const clean = sanitize([
    { shortcut: '/laporan', body: 'isi' },
    { shortcut: '', body: 'isi' },
    { shortcut: 'kosong', body: '' },
    { shortcut: 42, body: 'isi' },
    null, 'teks',
  ]);
  assert.deepEqual(JSON.parse(JSON.stringify(clean)), [{ shortcut: 'laporan', body: 'isi' }]);
  assert.equal(sanitize('bukan array').length, 0);
});

test('templates load lazily on composer focus and are cached', async () => {
  const h = harness();
  assert.deepEqual(h.calls.invoke, []);
  h.fire('focusin', { target: h.box });
  await tick();
  assert.deepEqual(h.calls.invoke, ['quick_replies']);
  h.type('/lap');
  assert.equal(h.host().attrs['data-whatrust'], 'quick-replies');
  h.fire('focusin', { target: h.box }); // fresh cache: no second fetch
  await tick();
  assert.deepEqual(h.calls.invoke, ['quick_replies']);
});

test('Enter picks: token replaced via insertText, never sent', async () => {
  const h = harness();
  h.fire('focusin', { target: h.box });
  await tick();
  h.type('/laporan');
  const enter = h.key('Enter');
  assert.equal(enter.prevented, true);
  assert.equal(enter.stopped, true);
  assert.equal(h.calls.exec.length, 1);
  assert.equal(h.calls.exec[0][0], 'insertText');
  // Expanded, multi-line, unknown {nama} preserved.
  assert.match(h.calls.exec[0][1], /^Laporan \d{1,2} \w+ \d{4} jam \d{2}:\d{2}\nBaris kedua \{nama\}$/);
  // Selection covered exactly the typed token.
  assert.deepEqual(h.selection.range.start, [h.text, 0]);
  assert.deepEqual(h.selection.range.end, [h.text, 8]);
  assert.equal(h.host().removed, true);
});

test('arrows move the selection and Tab picks it', async () => {
  const h = harness();
  h.fire('focusin', { target: h.box });
  await tick();
  h.type('/');
  const down = h.key('ArrowDown');
  assert.equal(down.prevented, true);
  const tab = h.key('Tab');
  assert.equal(tab.prevented, true);
  assert.deepEqual(h.calls.exec, [['insertText', 'Cut-off malam ini']]);
});

test('no match: Esc and space close the panel, typed text untouched', async () => {
  const h = harness();
  h.fire('focusin', { target: h.box });
  await tick();
  h.type('/menu');
  const esc = h.key('Escape');
  assert.equal(esc.prevented, true);
  assert.equal(h.host().removed, true);
  assert.deepEqual(h.calls.exec, []);
  assert.equal(h.text.textContent, '/menu');

  h.type('/menu');
  const space = h.key(' ');
  assert.equal(space.prevented, false); // the space is typed normally
  assert.equal(h.host().removed, true);
  assert.deepEqual(h.calls.exec, []);
});

test('live update via window.__whatrustQuickReplies replaces the cache', async () => {
  const h = harness();
  h.window.__whatrustQuickReplies([{ shortcut: 'baru', body: 'Template baru' }]);
  h.type('/baru');
  h.key('Enter');
  assert.deepEqual(h.calls.exec, [['insertText', 'Template baru']]);
  assert.deepEqual(h.calls.invoke, []); // push made a fetch unnecessary
});

test('source has no auto-send path and no leftover zeph identifiers', () => {
  // Nothing that could press WhatsApp's send button or fake an Enter send.
  assert.doesNotMatch(source, /\.click\s*\(/);
  assert.doesNotMatch(source, /KeyboardEvent/);
  assert.doesNotMatch(source, /data-icon\s*=\s*['"]send|aria-label[^)]*(send|kirim)/i);
  assert.doesNotMatch(source, /requestSubmit|\.submit\s*\(/);
  // Enter handling must swallow the event while the panel is open.
  assert.match(source, /e\.key === "Enter"[\s\S]{0,200}preventDefault\(\)/);
  assert.match(source, /execCommand\("insertText"/);
  // Attribution header aside, every identifier was renamed to whatrust.
  const withoutHeader = source.replace(/Adapted from Zeph by JizdanYr \(MIT License\)[^\n]*/, '');
  assert.doesNotMatch(withoutHeader, /zeph/i);
  assert.match(source, /Adapted from Zeph by JizdanYr \(MIT License\)/);
});
