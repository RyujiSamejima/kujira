import { LineView, invoke, fmtBytes } from './view.js';

const follow = document.getElementById('follow');
const v = new LineView(document.getElementById('view'), {
  fetch: (first, n) => invoke('view', { first, n }),
  onChange: (r) => { document.getElementById('count').textContent = `${r.total.toLocaleString()} 行`; },
});

// 新着通知(バックエンドから最大 20Hz、変化のある時だけ)
// payload = 行数。先に入れておくと末尾追従の位置が1回の取得で決まる
window.__TAURI__.event.listen('grew', (e) => { v.total = e.payload; v.refresh(); });
const setFollow = (on) => { follow.checked = v.follow = on; if (on) v.refresh(); };
follow.addEventListener('change', () => setFollow(follow.checked));
setFollow(true);
// 手でスクロールして末尾から離れたら追従を外す / 末尾に戻ったら付ける
v.el.addEventListener('wheel', (e) => { if (e.deltaY < 0) setFollow(false); else if (v.atBottom()) setFollow(true); }, { capture: true });
v.sb.addEventListener('pointerdown', () => setFollow(false), { capture: true });

document.getElementById('view').addEventListener('keydown', (e) => {
  const pg = v.rows - 1;
  const m = { ArrowDown: 1, ArrowUp: -1, PageDown: pg, PageUp: -pg }[e.key];
  if (m) { if (m < 0) setFollow(false); v.scrollTo(v.top + m); if (v.atBottom()) setFollow(true); e.preventDefault(); }
  if (e.key === 'End') setFollow(true);
  if (e.key === 'Home') { setFollow(false); v.scrollTo(0); }
});

async function status() {
  const i = await invoke('info');
  document.getElementById('src').textContent = `${i.source} (${i.encoding})`;
  document.getElementById('mem').textContent = `RSS ${fmtBytes(i.rss)}`;
}
status(); setInterval(status, 2000);
v.refresh();
document.getElementById('view').focus();
