// Quick replies for WhatsApp Web: typing "/" at the start of a word in the
// chat composer opens a panel of saved templates (from the Rust
// `quick_replies` command, e.g. /laporan, /cutoff). Picking one only fills
// the composer, replacing the typed /shortcut token; sending always stays
// with the person. A query that matches nothing (a bot's "/menu") is left
// exactly as typed.
//
// Adapted from Zeph by JizdanYr (MIT License), itself a fork of whatRust
// by Karem. Unlike the original the focus never leaves the composer:
// the token is typed in the message box itself and replaced in place.
(function () {
  "use strict";
  if (!window.location || window.location.origin !== "https://web.whatsapp.com") return;
  if (window.__whatrustQuickRepliesInstalled) return;
  window.__whatrustQuickRepliesInstalled = true;

  // Chat composer only: scoped to #main footer so the search box (#side)
  // and media caption fields elsewhere never trigger the panel.
  var COMPOSER =
    "#main footer [contenteditable='true']," +
    "#main footer [data-lexical-editor='true']," +
    "#main footer div[role='textbox'][contenteditable]";
  var MONTHS_ID = ["Januari", "Februari", "Maret", "April", "Mei", "Juni",
    "Juli", "Agustus", "September", "Oktober", "November", "Desember"];
  var CSS =
    ":host{color-scheme:light dark}" +
    ".panel{position:fixed;z-index:2147483646;box-sizing:border-box;display:flex;flex-direction:column;overflow:hidden;border:1px solid light-dark(#d1d7db,#2a3942);border-radius:12px;background:light-dark(#fff,#233138);color:light-dark(#111b21,#e9edef);font:400 14px/1.4 system-ui,-apple-system,\"Segoe UI\",Roboto,sans-serif;box-shadow:0 8px 28px #0005}" +
    ".head{flex:none;display:flex;justify-content:space-between;gap:12px;padding:8px 14px 4px;font-size:12px;color:light-dark(#54656f,#8696a0)}" +
    "ul{flex:1;min-height:0;margin:0;padding:6px;overflow-y:auto;overscroll-behavior:contain;list-style:none;scrollbar-width:thin}" +
    "li{padding:8px 10px;border-radius:8px;cursor:pointer}" +
    "b{display:block;font-weight:600;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}" +
    "small{display:-webkit-box;-webkit-box-orient:vertical;-webkit-line-clamp:2;overflow:hidden;white-space:pre-wrap;overflow-wrap:anywhere;font-size:13px;color:light-dark(#54656f,#aebac1)}" +
    "li[aria-selected=true]{background:light-dark(#e7f6f0,#0a332c)}" +
    ".empty{padding:10px 14px 14px;color:light-dark(#54656f,#8696a0)}" +
    "@media(forced-colors:active){li[aria-selected=true]{forced-color-adjust:none;background:Highlight;color:HighlightText}}";

  // Interface language, injected by Rust (window.__WR_LANG) before page load.
  function L(id, en, pt) {
    return window.__WR_LANG === "id" ? id : window.__WR_LANG === "pt-BR" ? pt : en;
  }
  function words() {
    return {
      title: L("Balasan cepat", "Quick replies", "Respostas rápidas"),
      hint: L("Enter pilih · Esc tutup", "Enter to pick · Esc to close", "Enter escolhe · Esc fecha"),
      empty: L("Tidak ada template yang cocok — teks tetap seperti diketik.",
        "No matching template — your text stays as typed.",
        "Nenhum modelo corresponde — seu texto fica como digitado.")
    };
  }

  // ---- pure logic (exposed for tests) -------------------------------------
  function fold(s) {
    return String(s == null ? "" : s).toLowerCase().normalize("NFD").replace(/[\u0300-\u036f]/g, "");
  }
  // Keep only well-formed {shortcut, body} entries; shortcut loses any
  // leading slash the settings side may have stored.
  function sanitize(list) {
    if (!Array.isArray(list)) return [];
    var out = [];
    list.forEach(function (r) {
      if (!r || typeof r.shortcut !== "string" || typeof r.body !== "string") return;
      var shortcut = r.shortcut.replace(/^\/+/, "").trim();
      if (shortcut && r.body) out.push({ shortcut: shortcut, body: r.body });
    });
    return out;
  }
  // Case/accent-insensitive match on shortcut or body; shortcut-prefix hits
  // first, then shortcut-substring, then body-only; stable within a rank.
  function filterTemplates(list, query) {
    var q = fold(String(query || "").trim());
    if (!q) return list.slice();
    var ranked = [[], [], []];
    list.forEach(function (r) {
      var s = fold(r.shortcut);
      if (s.indexOf(q) === 0) ranked[0].push(r);
      else if (s.indexOf(q) >= 0) ranked[1].push(r);
      else if (fold(r.body).indexOf(q) >= 0) ranked[2].push(r);
    });
    return ranked[0].concat(ranked[1], ranked[2]);
  }
  // {tanggal} -> Indonesian local date, {jam} -> local HH:MM. Anything
  // else in braces is left exactly as written.
  function expandVariables(body, now) {
    var d = now && typeof now.getDate === "function" ? now : new Date();
    var tanggal = d.getDate() + " " + MONTHS_ID[d.getMonth()] + " " + d.getFullYear();
    var jam = ("0" + d.getHours()).slice(-2) + ":" + ("0" + d.getMinutes()).slice(-2);
    return String(body).replace(/\{tanggal\}|\{jam\}/g, function (m) {
      return m === "{tanggal}" ? tanggal : jam;
    });
  }
  // A /token at the very start of the text or right after whitespace,
  // ending at the caret. "30/12" and "https://x" are not tokens.
  function detectToken(textBeforeCaret) {
    var m = /(?:^|\s)\/([\p{L}\p{N}_-]*)$/u.exec(String(textBeforeCaret || ""));
    if (!m) return null;
    return { query: m[1], start: m.index + m[0].length - m[1].length - 1, length: m[1].length + 1 };
  }

  // ---- template cache ------------------------------------------------------
  var list = [], loaded = false, inflight = null, lastAttempt = 0;
  function setList(next) {
    list = sanitize(next);
    loaded = true;
    if (ui) { if (list.length) render(true); else close(); }
  }
  // Lazy: only on composer focus or when a token is typed, then cached.
  // A failed invoke (command not registered yet) retries on a later focus.
  function refresh(force) {
    var t = window.__TAURI__;
    if (!t || !t.core || typeof t.core.invoke !== "function") return null;
    if (inflight) return inflight;
    var now = Date.now();
    if (!force && now - lastAttempt < 5000) return null;
    lastAttempt = now;
    inflight = t.core.invoke("quick_replies").then(function (r) {
      inflight = null;
      if (Array.isArray(r)) setList(r);
    }).catch(function () { inflight = null; });
    return inflight;
  }
  // Live update pushed from Rust after the templates change in Settings.
  window.__whatrustQuickReplies = function (next) { setList(next); };

  // ---- composer helpers ----------------------------------------------------
  function composerOf(target) {
    if (!target || typeof target.closest !== "function") return null;
    var box = target.closest(COMPOSER);
    if (!box || box.isContentEditable === false) return null;
    var label = typeof box.getAttribute === "function" ? box.getAttribute("aria-label") || "" : "";
    if (/caption|keterangan|search|pesquisa/i.test(label)) return null;
    return box;
  }
  // Text segments of the composer in reading order; <br> and block breaks
  // count as one "\n" so offsets line up with detectToken's view.
  function segments(box) {
    var out = [], length = 0;
    (function walk(node, isRoot) {
      if (node.nodeType === 3) {
        out.push({ node: node, start: length, text: node.textContent || "" });
        length += (node.textContent || "").length;
        return;
      }
      if (node.nodeName === "BR") { out.push({ node: null, start: length, text: "\n" }); length += 1; return; }
      var block = !isRoot && /^(P|DIV|LI)$/.test(node.nodeName || "");
      if (block && length > 0) { out.push({ node: null, start: length, text: "\n" }); length += 1; }
      Array.prototype.forEach.call(node.childNodes || [], function (c) { walk(c, false); });
    })(box, true);
    return out;
  }
  function textBeforeCaret(box) {
    var sel = window.getSelection && window.getSelection();
    if (!sel || !sel.rangeCount || !sel.anchorNode) return null;
    if (sel.anchorNode !== box && !(box.contains && box.contains(sel.anchorNode))) return null;
    if (sel.anchorNode.nodeType === 3) {
      var segs = segments(box), out = "";
      for (var i = 0; i < segs.length; i++) {
        if (segs[i].node === sel.anchorNode) return out + segs[i].text.slice(0, sel.anchorOffset);
        out += segs[i].text;
      }
      return null;
    }
    try {
      var range = sel.getRangeAt(0).cloneRange();
      range.selectNodeContents(box);
      range.setEnd(sel.anchorNode, sel.anchorOffset);
      return range.toString();
    } catch (e) { return null; }
  }
  // Map a text offset back to a DOM position; null on a synthetic newline.
  function positionAt(box, offset) {
    var segs = segments(box);
    for (var i = 0; i < segs.length; i++) {
      var seg = segs[i];
      if (offset >= seg.start && offset <= seg.start + seg.text.length) {
        return seg.node ? { node: seg.node, offset: offset - seg.start } : null;
      }
    }
    return null;
  }

  // ---- panel ---------------------------------------------------------------
  var ui = null, suppressUntil = 0;
  function el(tag, attrs, text) {
    var e = document.createElement(tag);
    Object.keys(attrs || {}).forEach(function (k) { e.setAttribute(k, attrs[k]); });
    if (text) e.textContent = text;
    return e;
  }
  function close() {
    if (!ui) return;
    var old = ui;
    ui = null;
    if (old.host.remove) old.host.remove();
  }
  function select(i) {
    if (!ui || !ui.hits.length) return;
    ui.at = Math.max(0, Math.min(i, ui.hits.length - 1));
    Array.prototype.forEach.call(ui.ul.children, function (li, n) {
      li.setAttribute("aria-selected", String(n === ui.at));
      if (n === ui.at && li.scrollIntoView) li.scrollIntoView({ block: "nearest" });
    });
  }
  function render(keepSelection) {
    if (!ui) return;
    ui.hits = filterTemplates(list, ui.query);
    ui.ul.replaceChildren();
    if (!ui.hits.length) {
      ui.ul.append(el("li", { "class": "empty", role: "option", "aria-disabled": "true" }, words().empty));
      ui.at = 0;
      return;
    }
    ui.hits.forEach(function (r, i) {
      var li = el("li", { role: "option", id: "whatrust-qr-" + i });
      li.append(el("b", { dir: "auto" }, "/" + r.shortcut));
      li.append(el("small", { dir: "auto" }, r.body));
      // mousedown, not a later press event: preventDefault keeps the
      // composer's focus and caret exactly where they are.
      li.addEventListener("mousedown", function (e) {
        e.preventDefault();
        if (!e.button) pick(r);
      });
      li.addEventListener("mousemove", function () { if (ui && ui.at !== i) select(i); });
      ui.ul.append(li);
    });
    select(keepSelection ? ui.at : 0);
  }
  function place() {
    if (!ui) return;
    var anchor = (ui.box.closest && ui.box.closest("footer")) || ui.box;
    var rect = anchor.getBoundingClientRect();
    var width = Math.min(480, Math.max(280, rect.width));
    ui.panel.style.left = Math.max(12, Math.min(rect.left, window.innerWidth - width - 12)) + "px";
    ui.panel.style.width = width + "px";
    ui.panel.style.bottom = window.innerHeight - rect.top + 8 + "px";
    ui.panel.style.maxHeight = Math.max(160, Math.min(360, rect.top - 16)) + "px";
  }
  function open(box, query) {
    var w = words();
    var host = el("div", { "data-whatrust": "quick-replies" });
    var root = host.attachShadow({ mode: "open" });
    var panel = el("div", { "class": "panel" });
    var head = el("div", { "class": "head" });
    head.append(el("span", {}, w.title), el("span", {}, w.hint));
    var ul = el("ul", { role: "listbox", "aria-label": w.title });
    panel.append(head, ul);
    root.append(el("style", {}, CSS), panel);
    ui = { host: host, panel: panel, ul: ul, box: box, query: query, hits: [], at: 0 };
    (document.body || document.documentElement).append(host);
    place();
    render(false);
  }

  // Replace the /token with the expanded body. Filling the composer is
  // all this ever does; the message is sent only by the person.
  function pick(reply) {
    if (!ui) return;
    var box = ui.box;
    close();
    if (!box.isConnected) return;
    var before = textBeforeCaret(box);
    var token = before == null ? null : detectToken(before);
    if (!token) return; // caret moved away: leave the text as typed
    var text = expandVariables(reply.body, new Date());
    box.focus();
    var from = positionAt(box, token.start);
    var to = positionAt(box, token.start + token.length);
    var sel = window.getSelection && window.getSelection();
    if (from && to && sel && document.createRange) {
      var range = document.createRange();
      range.setStart(from.node, from.offset);
      range.setEnd(to.node, to.offset);
      sel.removeAllRanges();
      sel.addRange(range);
    }
    suppressUntil = Date.now() + 300; // our own insert must not reopen
    var done = false;
    try { done = document.execCommand("insertText", false, text); } catch (e) { done = false; }
    if (!done && typeof DataTransfer === "function" && typeof ClipboardEvent === "function") {
      // WhatsApp's editor takes a paste where a direct insert is refused;
      // the selection still covers the token, so the paste replaces it.
      var data = new DataTransfer();
      data.setData("text/plain", text);
      box.dispatchEvent(new ClipboardEvent("paste",
        { clipboardData: data, bubbles: true, cancelable: true }));
    }
  }

  // Open/update/close from the composer's current text before the caret.
  function check(box) {
    if (!list.length) { close(); return; }
    var before = textBeforeCaret(box);
    var token = before == null ? null : detectToken(before);
    if (!token) { close(); return; }
    if (!ui || ui.box !== box) { close(); open(box, token.query); return; }
    if (ui.query !== token.query) { ui.query = token.query; render(false); }
  }

  document.addEventListener("focusin", function (e) {
    var box = composerOf(e.target);
    if (box) {
      if (!loaded || Date.now() - lastAttempt > 60000) refresh(true);
    } else if (ui && e.target !== ui.host) close();
  });
  document.addEventListener("input", function (e) {
    if (e.isComposing || Date.now() < suppressUntil) return;
    var box = composerOf(e.target);
    if (!box) return;
    if (!loaded) {
      // Token typed before the first fetch landed: fetch, then re-check
      // against whatever the composer holds by then.
      var pending = refresh(false);
      if (pending) pending.then(function () {
        if (box.isConnected && document.activeElement &&
            (document.activeElement === box || box.contains(document.activeElement))) check(box);
      });
      return;
    }
    check(box);
  }, true);
  document.addEventListener("keydown", function (e) {
    if (!ui) return;
    var box = composerOf(e.target);
    if (e.key === "Escape" && !box) { close(); return; }
    if (!box || box !== ui.box) return;
    if (e.isComposing || e.ctrlKey || e.metaKey || e.altKey) return;
    if (e.key === "Enter" || e.key === "Tab") {
      // While the panel is open these pick (or just close on no match);
      // they must never reach WhatsApp as a send / focus change.
      e.preventDefault();
      e.stopPropagation();
      if (e.stopImmediatePropagation) e.stopImmediatePropagation();
      if (e.repeat) return;
      if (ui.hits.length) pick(ui.hits[ui.at]); else close();
    } else if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      e.stopPropagation();
      if (e.repeat || !ui.hits.length) return;
      select((ui.at + (e.key === "ArrowDown" ? 1 : -1) + ui.hits.length) % ui.hits.length);
    } else if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      close(); // typed text stays untouched
    } else if (e.key === " ") {
      close(); // token ended; the space itself is typed normally
    }
  }, true);
  document.addEventListener("keyup", function (e) {
    if (!ui || e.isComposing) return;
    if (e.key === "ArrowLeft" || e.key === "ArrowRight" || e.key === "Home" || e.key === "End") {
      var box = composerOf(e.target);
      if (box === ui.box) check(box);
    }
  }, true);
  document.addEventListener("mousedown", function (e) {
    if (ui && e.target !== ui.host && composerOf(e.target) !== ui.box) close();
  }, true);
  window.addEventListener("resize", place);

  // Pure helpers for the test file; harmless on the page.
  window.__whatrustQuickRepliesTest = {
    sanitize: sanitize,
    filterTemplates: filterTemplates,
    expandVariables: expandVariables,
    detectToken: detectToken
  };
})();
