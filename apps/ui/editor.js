// エディタの薄いフロント。
// - キャレットは {line, col}(col は JS 文字列 = UTF-16 単位)。UTF-8 への変換は Rust 側。
// - 入力は隠し textarea。IME の未確定文字列はここ(フロント)だけで重ねて描画し、
//   compositionend で確定文字列を 1 回だけ replace する。
// - 編集は 1 本の Promise 列で直列化(キー連打で順序が入れ替わらないように)。
import { LineView, invoke, fmtBytes } from './view.js';

const $ = (id) => document.getElementById(id);
const viewEl = $('view');
const caretEl = Object.assign(document.createElement('div'), { className: 'caret' });
const ta = Object.assign(document.createElement('textarea'), { className: 'input', spellcheck: false, autocomplete: 'off' });
ta.setAttribute('autocorrect', 'off'); ta.setAttribute('autocapitalize', 'off');

let caret = { line: 0, col: 0 };
let goalCol = null;      // 上下移動で保つ列
let comp = null;         // 未確定文字列(IME 変換中のみ非 null)
let chain = Promise.resolve();

const v = new LineView(viewEl, {
  fetch: (first, n) => invoke('view', { first, n }),
  onChange: (r) => { $('count').textContent = `${r.total.toLocaleString()} 行${r.done ? '' : '(索引作成中)'}`; },
});
v.overlay.append(caretEl, ta);

// 行の描画。キャレット行で変換中なら [前][未確定][後] にする。
v.decorate = (i, row, text) => {
  if (comp !== null && i === caret.line) {
    const c = Math.min(caret.col, text.length);
    const s = Object.assign(document.createElement('span'), { className: 'ime', textContent: comp });
    row.replaceChildren(text.slice(0, c), s, text.slice(c));
  } else {
    row.textContent = text;
  }
};
v.onRender = placeCaret;

function placeCaret() {
  const t = v.lineText(caret.line);
  if (t !== undefined && caret.col > t.length) caret.col = t.length;
  const row = v.rowEl(caret.line);
  if (!row || caret.line >= Math.max(1, v.total)) { caretEl.style.display = 'none'; return; }
  caretEl.style.display = '';
  const base = v.linesEl.getBoundingClientRect();
  const x = xOf(row, caret.col) - base.left;
  const y = row.offsetTop;
  caretEl.style.left = x + 'px'; caretEl.style.top = y + 'px';
  // textarea をキャレット位置へ(IME の候補ウィンドウがここに出る)
  ta.style.left = x + 'px'; ta.style.top = y + 'px';
  $('pos').textContent = `${caret.line + 1}:${caret.col + 1}`;
}

// 行内 col(UTF-16)の x 座標。変換中ならキャレットは未確定文字列の後ろ。
function xOf(row, col) {
  const ime = row.querySelector('.ime');
  if (ime) return ime.getBoundingClientRect().right;
  const node = row.firstChild;
  if (!node || node.nodeType !== Node.TEXT_NODE || col === 0) return row.getBoundingClientRect().left;
  const r = document.createRange();
  const c = Math.min(col, node.length);
  r.setStart(node, c - 1); r.setEnd(node, c);
  const rects = r.getClientRects();
  return (rects[rects.length - 1] || r.getBoundingClientRect()).right;
}

function ensureVisible() {
  if (caret.line < v.top) v.top = caret.line;
  else if (caret.line >= v.top + v.rows) v.top = caret.line - v.rows + 1;
  return v.refresh();
}

// args は関数: 前の編集が終わってからのキャレットで引数を作る
function edit(cmd, args) {
  chain = chain.then(async () => {
    try {
      const c = await invoke(cmd, args());
      if (c && typeof c.line === 'number') caret = c;
      goalCol = null;
      await ensureVisible();
    } catch (e) { msg(String(e)); }
  });
  return chain;
}
const insertText = (text) => edit('replace', () => ({ l0: caret.line, c0: caret.col, l1: caret.line, c1: caret.col, text }));

async function historyOp(cmd) {
  chain = chain.then(async () => {
    const line = await invoke(cmd);
    if (line != null) { caret = { line, col: 0 }; await ensureVisible(); }
    updateInfo();
  });
}

// ---- IME / 入力 ----
const logEl = $('log');
function log(...a) {
  if (!$('showlog').checked) return;
  logEl.textContent += a.join(' ') + '\n';
  if (logEl.textContent.length > 20000) logEl.textContent = logEl.textContent.slice(-10000);
  logEl.scrollTop = logEl.scrollHeight;
}
const q = (s) => JSON.stringify(s);

ta.addEventListener('compositionstart', (e) => { comp = ''; log('compositionstart', q(e.data)); v.render(); });
ta.addEventListener('compositionupdate', (e) => { comp = e.data ?? ''; log('compositionupdate', q(e.data)); v.render(); });
ta.addEventListener('compositionend', (e) => {
  const text = e.data || ta.value;
  log('compositionend', q(e.data), 'ta=' + q(ta.value), '→ insert', q(text));
  comp = null;
  ta.value = '';
  v.render();
  if (text) insertText(text);
});
ta.addEventListener('beforeinput', (e) => log('  beforeinput', e.inputType, q(e.data), 'isComposing=' + e.isComposing));
ta.addEventListener('input', (e) => {
  log('  input', e.inputType, q(e.data), 'isComposing=' + e.isComposing, 'ta=' + q(ta.value));
  // 変換中・変換由来の input は無視(確定は compositionend で 1 回だけ)
  if (comp !== null || e.isComposing || /Composition/.test(e.inputType)) return;
  const text = ta.value;
  ta.value = '';
  if (text) insertText(text);
});

ta.addEventListener('keydown', (e) => {
  // 変換中の Enter/矢印等は IME のもの。Safari は確定の Enter を keyCode 229 で送ってくる
  if (comp !== null || e.isComposing || e.keyCode === 229) { log('keydown(IME)', e.key, e.keyCode); return; }
  const mod = e.metaKey || e.ctrlKey;
  const k = e.key;
  let handled = true;
  if (mod && k.toLowerCase() === 'z') historyOp(e.shiftKey ? 'redo' : 'undo');
  else if (mod && k.toLowerCase() === 'y') historyOp('redo');
  else if (mod && k.toLowerCase() === 's') save();
  else if (k === 'Enter') insertText('\n');
  else if (k === 'Tab') insertText('\t');
  else if (k === 'Backspace') edit('delete_back', () => ({ line: caret.line, col: caret.col }));
  else if (k === 'Delete') edit('delete_fwd', () => ({ line: caret.line, col: caret.col }));
  else if (['ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown', 'PageUp', 'PageDown', 'Home', 'End'].includes(k)) queue(() => moveKey(k, mod));
  else handled = false;
  if (handled) e.preventDefault();
});
// キャレット移動も編集と同じ列に並べる(編集結果のキャレットを見てから動く)
function queue(fn) { chain = chain.then(fn).catch((e) => msg(String(e))); }
function moveKey(k, mod) {
  const t = v.lineText(caret.line) ?? '';
  const move = (line, col, keepGoal) => {
    caret = { line: Math.max(0, Math.min(line, Math.max(0, v.total - 1))), col: Math.max(0, col) };
    if (!keepGoal) goalCol = null;
    return ensureVisible();
  };
  const vert = (d) => { if (goalCol === null) goalCol = caret.col; return move(caret.line + d, goalCol, true); };
  // macOS 流: ⌘← / ⌘→ は行頭・行末、⌘↑ / ⌘↓ は文頭・文末
  if (mod) ({ ArrowLeft: () => (k = 'Home', mod = false), ArrowRight: () => (k = 'End', mod = false), ArrowUp: () => (k = 'Home'), ArrowDown: () => (k = 'End') })[k]?.();
  switch (k) {
    case 'ArrowLeft': return caret.col > 0 ? move(caret.line, caret.col - (isLow(t, caret.col - 1) ? 2 : 1)) : caret.line > 0 && move(caret.line - 1, 1e9);
    case 'ArrowRight': return caret.col < t.length ? move(caret.line, caret.col + (isLow(t, caret.col + 1) ? 2 : 1)) : move(caret.line + 1, 0);
    case 'ArrowUp': return vert(-1);
    case 'ArrowDown': return vert(1);
    case 'PageUp': v.top = Math.max(0, v.top - v.rows + 1); return vert(-(v.rows - 1));
    case 'PageDown': v.top = Math.min(v.maxTop(), v.top + v.rows - 1); return vert(v.rows - 1);
    case 'Home': return mod ? move(0, 0) : move(caret.line, 0);
    case 'End': return mod ? move(v.total - 1, 1e9) : move(caret.line, t.length);
  }
}
const isLow = (s, i) => { const c = s.charCodeAt(i); return c >= 0xdc00 && c <= 0xdfff; };

// クリックでキャレット移動
viewEl.addEventListener('mousedown', (e) => {
  if (e.target.closest('.sb')) return;
  e.preventDefault();
  const pos = hit(e.clientX, e.clientY);
  if (pos) queue(() => { caret = pos; goalCol = null; placeCaret(); });
  ta.focus();
});
function hit(x, y) {
  const r = document.caretRangeFromPoint?.(x, y);
  const p = r ? { node: r.startContainer, off: r.startOffset } : (() => { const c = document.caretPositionFromPoint?.(x, y); return c && { node: c.offsetNode, off: c.offset }; })();
  let row = p?.node && (p.node.nodeType === Node.TEXT_NODE ? p.node.parentElement : p.node).closest?.('.lines .row');
  if (!row) {
    // 行末より右・空行など: y から行を決めて行末へ
    const k = Math.floor((y - v.linesEl.getBoundingClientRect().top) / v.lh);
    const line = v.top + k;
    if (line >= v.total) return { line: Math.max(0, v.total - 1), col: 1e9 };
    return { line, col: 1e9 };
  }
  return { line: +row.dataset.line, col: p.node.nodeType === Node.TEXT_NODE ? p.off : 1e9 };
}
viewEl.addEventListener('focus', () => ta.focus());

// ---- ファイル操作 / 状態 ----
function msg(s) { $('msg').textContent = s; }
async function updateInfo() {
  try {
    const i = await invoke('info');
    if (i.path && !$('path').value) $('path').value = i.path;
    $('enc').textContent = `${i.encoding}${i.bom ? ' BOM' : ''}${i.can_undo ? ' ・変更あり' : ''}`;
    $('mem').textContent = `RSS ${fmtBytes(i.rss)}`;
  } catch { msg('ファイルを開いてください'); }
}
async function save() {
  chain = chain.then(async () => {
    try { const n = await invoke('save', { path: null }); msg(`保存しました (${n.toLocaleString()} bytes)`); updateInfo(); }
    catch (e) { msg('保存失敗: ' + e); }
  });
}
$('save').onclick = save;
$('open').onclick = async () => {
  try { await invoke('open', { path: $('path').value }); caret = { line: 0, col: 0 }; v.top = 0; await v.refresh(); updateInfo(); ta.focus(); }
  catch (e) { msg('開けません: ' + e); }
};
$('goto').addEventListener('keydown', (e) => {
  if (e.key !== 'Enter') return;
  const n = parseInt($('goto').value, 10);
  if (n > 0) { caret = { line: n - 1, col: 0 }; v.top = Math.max(0, n - 1 - (v.rows >> 1)); v.refresh(); ta.focus(); }
});
$('showlog').onchange = () => { logEl.style.display = $('showlog').checked ? '' : 'none'; };

// 索引作成中は行数が伸びるので、終わるまで時々取り直す
setInterval(() => { if (!v.done) v.refresh(); updateInfo(); }, 1000);
updateInfo();
v.refresh().catch(() => {});
ta.focus();
