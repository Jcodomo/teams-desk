// Teams Desk page script. Teams keeps its own look (fonts, colors, themes): nothing here restyles the page.
// Adds a Claude panel (Ctrl+Shift+Space or the ✦ in the tab bar) that rewrites, fixes or drafts the message
// you are typing, streaming the reply, and inserts it into the Teams compose box.
(() => {
  if (window.top !== window || window.__teamsDesk) return;
  window.__teamsDesk = true;
  const invoke = (cmd, args) => window.__TAURI_INTERNALS__.invoke(cmd, args || {});
  const log = (m) => invoke('debug_log', { msg: '[teams] ' + m }).catch(() => {});
  window.addEventListener('error', (e) => log('page error: ' + e.message));

  const el = (tag, props, ...kids) => {
    const n = document.createElement(tag);
    Object.assign(n, props || {});
    kids.flat().forEach((k) => k != null && n.append(k));
    return n;
  };
  const TONES = [['C', 'Team blend (default)'], ['A', 'A'], ['B', 'B'], ['professional', 'Professional'], ['friendly', 'Friendly (borrower)'], ['concise', 'Concise'], ['firm', 'Firm follow-up']];

  // The Teams compose box (rich editor) and the last messages in the open chat.
  const composer = () => document.querySelector('[data-tid="ckeditor"][contenteditable="true"], [role="textbox"][contenteditable="true"]');
  const chatText = () => [...document.querySelectorAll('[data-tid="chat-pane-message"], [data-tid="message-body-content"]')]
    .slice(-12).map((n) => n.innerText.trim()).filter(Boolean).reverse().join('\n---\n');

  function start() {
    if (!document.body) return setTimeout(start, 300);
    const host = el('div', { id: 'teams-desk-host' });
    host.style.cssText = 'position:fixed;z-index:2147483646;right:16px;bottom:16px;display:none';
    const root = host.attachShadow({ mode: 'open' });
    root.append(el('style', { textContent: `
      :host{all:initial}
      .p{width:380px;font:14px "Segoe UI","Segoe UI Web (West European)",-apple-system,sans-serif;color:var(--fg);background:var(--bg);
        border:1px solid var(--ln);border-radius:8px;box-shadow:0 8px 32px rgba(0,0,0,.28);padding:12px;display:flex;flex-direction:column;gap:8px}
      .p{--bg:#292929;--fg:#fff;--ln:#3d3d3d;--in:#1f1f1f;--dim:#adadad;--brand:#7f85f5;--brandbg:#5b5fc7}
      .p.light{--bg:#fff;--fg:#242424;--ln:#e0e0e0;--in:#f5f5f5;--dim:#616161;--brand:#5b5fc7;--brandbg:#5b5fc7}
      .h{display:flex;align-items:center;gap:8px;font-weight:600}.h span{flex:1}
      .x{border:0;background:none;color:var(--dim);font-size:16px;width:28px;height:28px;border-radius:4px;cursor:pointer}.x:hover{background:var(--ln);color:var(--fg)}
      select,input,textarea{font:inherit;color:var(--fg);background:var(--in);border:1px solid var(--ln);border-radius:4px;padding:6px 8px;outline:none}
      select:focus,input:focus,textarea:focus{border-bottom:2px solid var(--brand)}
      textarea{height:150px;resize:vertical}
      .row{display:flex;gap:6px;flex-wrap:wrap}
      button.b{flex:1;font:600 13px inherit;font-family:inherit;padding:6px 10px;border-radius:4px;border:1px solid var(--ln);background:var(--bg);color:var(--fg);cursor:pointer}
      button.b:hover{background:var(--ln)} button.b:disabled{opacity:.45;cursor:default}
      button.pri{background:var(--brandbg);border-color:var(--brandbg);color:#fff} button.pri:hover{filter:brightness(1.1);background:var(--brandbg)}
      .st{font-size:12px;color:var(--dim);min-height:16px}.st.err{color:#f1707b}
    ` }));
    const tone = el('select', {}, TONES.map(([v, t]) => el('option', { value: v, textContent: t })));
    tone.value = localStorage.getItem('teamsDesk.tone') || 'C';
    tone.onchange = () => localStorage.setItem('teamsDesk.tone', tone.value);
    const instr = el('input', { placeholder: 'Optional: what to say or change' });
    const out = el('textarea', { placeholder: 'The result appears here. You can edit it before inserting.' });
    const st = el('div', { className: 'st' });
    const say = (m, bad) => { st.textContent = m; st.className = 'st' + (bad ? ' err' : ''); };
    const bRe = el('button', { className: 'b', textContent: 'Rewrite' });
    const bFix = el('button', { className: 'b', textContent: 'Fix grammar' });
    const bDraft = el('button', { className: 'b', textContent: 'Draft reply' });
    const bIns = el('button', { className: 'b pri', textContent: 'Insert', disabled: true });
    const bCopy = el('button', { className: 'b', textContent: 'Copy', disabled: true });
    const close = el('button', { className: 'x', textContent: '\u2715', title: 'Close (Esc)' });
    const panel = el('div', { className: 'p' },
      el('div', { className: 'h' }, el('span', { textContent: '\u2726 Claude' }), close),
      tone, el('div', { className: 'row' }, bRe, bFix, bDraft), instr, out,
      el('div', { className: 'row' }, bIns, bCopy), st);
    root.append(panel);
    document.body.append(host);

    // Match Teams' current theme (light or dark) by its page background.
    const syncTheme = () => {
      const c = (getComputedStyle(document.body).backgroundColor.match(/\d+/g) || [41, 41, 41]).map(Number);
      panel.classList.toggle('light', 0.299 * c[0] + 0.587 * c[1] + 0.114 * c[2] > 128);
    };
    const show = (on) => { host.style.display = on ? '' : 'none'; if (on) { syncTheme(); instr.focus(); } };
    const toggle = () => show(host.style.display === 'none');
    close.onclick = () => show(false);
    root.addEventListener('keydown', (e) => { e.stopPropagation(); if (e.key === 'Escape') show(false); });
    root.addEventListener('keypress', (e) => e.stopPropagation());
    root.addEventListener('keyup', (e) => e.stopPropagation());
    window.addEventListener('keydown', (e) => { if (e.ctrlKey && e.shiftKey && e.code === 'Space') { e.preventDefault(); toggle(); } }, true);
    try { window.__TAURI__.event.listen('claude-toggle', toggle); } catch (_) {}

    async function run(action) {
      const box = composer();
      const typed = (box && box.innerText.trim()) || '';
      const text = action === 'draft' ? chatText() : (out.value.trim() && !typed ? out.value : typed);
      if (!text) { say(action === 'draft' ? 'Open a chat first.' : 'Type a message in Teams first.', true); return; }
      [bRe, bFix, bDraft, bIns, bCopy].forEach((b) => (b.disabled = true));
      say(action === 'grammar' ? 'Fixing grammar\u2026' : action === 'draft' ? 'Drafting\u2026' : 'Rewriting\u2026');
      let live = '', un = null;
      try { un = await window.__TAURI__.event.listen('claude-delta', (e) => { live += e.payload; out.value = live; }); } catch (_) {}
      try {
        out.value = '';
        out.value = await invoke('claude_run', { action, tone: tone.value, text, instruction: instr.value });
        say('Done. Review it, then Insert.');
        bIns.disabled = bCopy.disabled = false;
      } catch (e) { say(String(e), true); }
      finally { if (un) un(); [bRe, bFix, bDraft].forEach((b) => (b.disabled = false)); }
    }
    bRe.onclick = () => run('rewrite');
    bFix.onclick = () => run('grammar');
    bDraft.onclick = () => run('draft');
    bCopy.onclick = () => navigator.clipboard.writeText(out.value).then(() => say('Copied.'));
    bIns.onclick = () => {
      const box = composer();
      if (!box) { say('Click into the Teams message box first.', true); return; }
      box.focus();
      document.execCommand('selectAll');
      document.execCommand('insertText', false, out.value);
      say('Inserted. Press Enter in Teams to send.');
    };
    log('ready');
  }
  start();
})();
