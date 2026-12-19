// 薄い表示窓。行数がどれだけ大きくても、DOM は見えている行ぶんだけ。
// スクロールはネイティブではなく自前(ブラウザの要素高さ上限を超える行数に対応するため)。
//
//   const v = new LineView(el, { fetch: (first, n) => invoke('view', {first, n}) })
//   v.total, v.top, v.rows, v.lineText(i), v.scrollTo(line), v.refresh()
//   v.decorate(i, rowEl, text) を上書きすると行の描画を差し替えられる(エディタの IME 表示用)

export class LineView {
  constructor(el, { fetch, onChange }) {
    this.el = el;
    this.fetchFn = fetch;
    this.onChange = onChange || (() => {});
    this.total = 0;
    this.top = 0;
    this.win = { first: 0, lines: [] };
    this.busy = false;
    this.again = false;
    this.follow = false; // true なら常に末尾を表示(ログ用)
    el.innerHTML = '<div class="gutter"></div><div class="lines"></div><div class="overlay"></div><div class="sb"><div class="thumb"></div></div>';
    this.gutter = el.querySelector('.gutter');
    this.linesEl = el.querySelector('.lines');
    this.overlay = el.querySelector('.overlay'); // キャレット等(行の再利用対象外)
    this.sb = el.querySelector('.sb');
    this.thumb = el.querySelector('.thumb');
    this.lh = parseFloat(getComputedStyle(el).getPropertyValue('--lh')) || 20;
    el.addEventListener('wheel', (e) => {
      e.preventDefault();
      const d = e.deltaMode === 1 ? e.deltaY : e.deltaY / this.lh;
      this.wheelAcc = (this.wheelAcc || 0) + d;
      const step = Math.trunc(this.wheelAcc);
      if (step) { this.wheelAcc -= step; this.scrollTo(this.top + step); }
    }, { passive: false });
    this.thumb.addEventListener('pointerdown', (e) => this.dragThumb(e));
    this.sb.addEventListener('pointerdown', (e) => {
      if (e.target !== this.sb) return;
      const r = this.sb.getBoundingClientRect();
      this.scrollTo(Math.round(((e.clientY - r.top) / r.height) * this.total - this.rows / 2));
    });
    new ResizeObserver(() => this.refresh()).observe(el);
  }

  get rows() { return Math.max(1, Math.floor(this.el.clientHeight / this.lh)); }
  maxTop() { return Math.max(0, this.total - this.rows); }
  atBottom() { return this.top >= this.maxTop(); }

  lineText(i) {
    const k = i - this.win.first;
    return k >= 0 && k < this.win.lines.length ? this.win.lines[k] : undefined;
  }

  scrollTo(line) {
    const t = Math.max(0, Math.min(Math.round(line), this.maxTop()));
    if (t === this.top) return;
    this.top = t;
    this.render();
    this.refresh();
  }

  // 表示窓を取りに行く。実行中なら1回だけ追加で取り直す(要求を溜めない)。
  async refresh() {
    if (this.busy) { this.again = true; return; }
    this.busy = true;
    try {
      do {
        this.again = false;
        if (this.follow) this.top = this.maxTop();
        const v = await this.fetchFn(this.top, this.rows + 1);
        this.total = v.total;
        this.done = v.done;
        if (this.top > this.maxTop() || (this.follow && this.top !== this.maxTop())) { this.top = this.maxTop(); this.again = true; }
        this.win = { first: v.first, lines: v.lines };
        this.render();
        this.onChange(v);
      } while (this.again);
    } finally { this.busy = false; }
  }

  render() {
    const rows = this.rows + 1;
    const mk = (parent) => { while (parent.children.length < rows) { const d = document.createElement('div'); d.className = 'row'; parent.appendChild(d); }
                             while (parent.children.length > rows) parent.lastChild.remove(); };
    mk(this.gutter); mk(this.linesEl);
    for (let k = 0; k < rows; k++) {
      const i = this.top + k;
      const g = this.gutter.children[k], r = this.linesEl.children[k];
      g.style.top = r.style.top = (k * this.lh) + 'px';
      r.dataset.line = i;
      if (i >= this.total) { g.textContent = ''; r.textContent = ''; continue; }
      g.textContent = String(i + 1);
      const t = this.lineText(i);
      this.decorate(i, r, t === undefined ? '' : t);
    }
    const h = this.sb.clientHeight;
    const th = this.total ? Math.max(24, h * Math.min(1, this.rows / this.total)) : h;
    this.thumb.style.height = th + 'px';
    this.thumb.style.top = (this.maxTop() ? (this.top / this.maxTop()) * (h - th) : 0) + 'px';
    this.onRender?.();
  }

  decorate(_i, row, text) { row.textContent = text; }

  rowEl(i) { return this.linesEl.children[i - this.top]; }

  dragThumb(e) {
    e.preventDefault();
    const y0 = e.clientY, t0 = this.top, h = this.sb.clientHeight - this.thumb.offsetHeight;
    const mv = (ev) => this.scrollTo(t0 + ((ev.clientY - y0) / Math.max(1, h)) * this.maxTop());
    const up = () => { removeEventListener('pointermove', mv); removeEventListener('pointerup', up); };
    addEventListener('pointermove', mv); addEventListener('pointerup', up);
  }
}

export const invoke = (cmd, args) => window.__TAURI__.core.invoke(cmd, args);
export const fmtBytes = (n) => n == null ? '-' : n < 1 << 20 ? (n / 1024).toFixed(0) + ' KiB' : (n / (1 << 20)).toFixed(1) + ' MiB';
