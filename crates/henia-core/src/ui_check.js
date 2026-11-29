// The layout check of `ui_check`, run in the page over the DevTools protocol. Every finding
// is a measurement of the page as rendered: boxes, computed styles, font metrics and hit
// tests. A rule that cannot measure something (text over a picture, a gradient) stays
// silent: a false alarm costs more than a miss. Only what is in the window is checked,
// so each finding can be outlined on the shot.
//
// Called as `(this function)({ selector })`; returns `{ findings: [...] }`.
async (opts) => {
  const VW = innerWidth;
  const VH = innerHeight;
  const root = (opts && opts.selector && document.querySelector(opts.selector)) || document.documentElement;
  const findings = [];
  const seen = new Set();

  // ---- helpers -------------------------------------------------------------------------
  const styles = new Map();
  const css = (el) => {
    let s = styles.get(el);
    if (!s) { s = getComputedStyle(el); styles.set(el, s); }
    return s;
  };
  const px = (v) => parseFloat(v) || 0;
  const r1 = (v) => Math.round(v * 10) / 10;
  const visible = (el) => !el.checkVisibility || el.checkVisibility({ opacityProperty: true, visibilityProperty: true, contentVisibilityAuto: true });
  const inView = (r) => r.width > 0 && r.height > 0 && r.right > 0 && r.bottom > 0 && r.left < VW && r.top < VH;
  const SKIP = new Set(['HEAD', 'SCRIPT', 'STYLE', 'LINK', 'META', 'TEMPLATE', 'NOSCRIPT', 'TITLE', 'BR', 'WBR']);
  const REPLACED = new Set(['IMG', 'SVG', 'VIDEO', 'CANVAS', 'IFRAME', 'INPUT', 'TEXTAREA', 'SELECT', 'OBJECT', 'EMBED', 'PICTURE', 'HR', 'PROGRESS', 'METER', 'AUDIO']);
  const INTERACTIVE = 'a[href],button,input:not([type=hidden]),select,textarea,summary,[role=button],[role=link],[role=checkbox],[role=radio],[role=switch],[role=tab],[role=menuitem],[role=menuitemcheckbox],[role=menuitemradio],[role=option],[tabindex]:not([tabindex="-1"])';
  const tooltip = (el) => {
    for (let e = el, i = 0; e && e.nodeType === 1 && i < 4; e = e.parentElement, i++) {
      if (e.hasAttribute('title') || e.hasAttribute('data-tip') || e.hasAttribute('data-tooltip') || e.hasAttribute('aria-describedby')) return true;
    }
    return false;
  };
  const disabled = (el) => !!el.closest(':disabled, [aria-disabled="true"], [inert]');
  const directText = (el) => {
    for (const n of el.childNodes) if (n.nodeType === 3 && n.textContent.trim()) return n;
    return null;
  };
  const textRect = (node) => {
    const range = document.createRange();
    range.selectNodeContents(node);
    const rects = [...range.getClientRects()].filter((r) => r.width > 0 && r.height > 0);
    return rects;
  };
  const isSvgInside = (el) => el instanceof SVGElement && el.tagName.toUpperCase() !== 'SVG';
  const pseudo = (el) => {
    for (const p of ['::before', '::after']) {
      const c = getComputedStyle(el, p).content;
      if (c && c !== 'none' && c !== 'normal' && c !== '""' && c !== "''") return true;
    }
    return false;
  };

  // Colors as sRGB bytes, whatever their CSS notation: one pixel painted on a canvas.
  const canvas = document.createElement('canvas');
  canvas.width = canvas.height = 1;
  const g = canvas.getContext('2d', { willReadFrequently: true });
  const colors = new Map();
  const rgba = (text) => {
    if (colors.has(text)) return colors.get(text);
    let c = [0, 0, 0, 0];
    if (text && text !== 'transparent') {
      g.clearRect(0, 0, 1, 1);
      g.fillStyle = '#000';
      g.fillStyle = text;
      g.fillRect(0, 0, 1, 1);
      const d = g.getImageData(0, 0, 1, 1).data;
      c = [d[0], d[1], d[2], d[3] / 255];
    }
    colors.set(text, c);
    return c;
  };
  const over = (top, bottom) => {
    const a = top[3] + bottom[3] * (1 - top[3]);
    if (a === 0) return [0, 0, 0, 0];
    return [0, 1, 2].map((i) => (top[i] * top[3] + bottom[i] * bottom[3] * (1 - top[3])) / a).concat(a);
  };
  const lum = (c) => {
    const [r, gr, b] = c.slice(0, 3).map((v) => { v /= 255; return v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4; });
    return 0.2126 * r + 0.7152 * gr + 0.0722 * b;
  };
  const ratio = (a, b) => { const [x, y] = [lum(a), lum(b)].sort((p, q) => q - p); return (x + 0.05) / (y + 0.05); };
  const opacity = (el) => {
    let o = 1;
    for (let e = el; e && e.nodeType === 1; e = e.parentElement) o *= px(css(e).opacity === '' ? 1 : css(e).opacity);
    return o;
  };
  const differs = (a, b) => Math.abs(a[0] - b[0]) + Math.abs(a[1] - b[1]) + Math.abs(a[2] - b[2]) > 6;

  /**
   * What is painted under a point, from the element `el` down: `null` when a picture or a
   * gradient is part of it, or when something else covers `el` there.
   */
  const backdrop = (el, x, y) => {
    const stack = document.elementsFromPoint(x, y);
    const at = stack.findIndex((e) => e === el || el.contains(e));
    if (at < 0) return null;
    for (let i = 0; i < at; i++) {
      const e = stack[i];
      if (e.contains(el)) continue;
      const bg = rgba(css(e).backgroundColor);
      if (bg[3] > 0.1 || css(e).backgroundImage !== 'none' || REPLACED.has(e.tagName.toUpperCase())) return null;
    }
    const layers = [];
    for (let i = at; i < stack.length; i++) {
      const e = stack[i];
      if (e !== el && el.contains(e)) continue;
      const s = css(e);
      if (s.backgroundImage !== 'none' || (REPLACED.has(e.tagName.toUpperCase()) && e.tagName.toUpperCase() !== 'INPUT' && e.tagName.toUpperCase() !== 'TEXTAREA') || s.backdropFilter !== 'none' || s.mixBlendMode !== 'normal') return null;
      const bg = rgba(s.backgroundColor);
      if (bg[3] === 0) continue;
      const layer = [bg[0], bg[1], bg[2], bg[3] * opacity(e)];
      layers.push(layer);
      if (layer[3] >= 0.999) break;
    }
    let color = [255, 255, 255, 1];
    for (let i = layers.length - 1; i >= 0; i--) color = over(layers[i], color);
    return color;
  };

  /** A short CSS path that finds the element: an id, or classes and positions from one. */
  const selectorOf = (el) => {
    if (el === document.documentElement) return 'html';
    if (el === document.body) return 'body';
    const parts = [];
    for (let e = el; e && e.nodeType === 1; e = e.parentElement) {
      if (e.id && /^[A-Za-z][\w-]*$/.test(e.id) && document.querySelectorAll('#' + e.id).length === 1) { parts.unshift('#' + e.id); break; }
      if (e === document.body) { parts.unshift('body'); break; }
      let s = e.tagName.toLowerCase();
      const cls = [...e.classList].filter((c) => /^[A-Za-z_-][\w-]*$/.test(c)).slice(0, 2);
      if (cls.length) s += '.' + cls.join('.');
      const p = e.parentElement;
      if (p) {
        const same = [...p.children].filter((c) => c.tagName === e.tagName);
        if (same.length > 1) s += `:nth-of-type(${same.indexOf(e) + 1})`;
      }
      parts.unshift(s);
      if (parts.length >= 6) break;
      try { if (document.querySelectorAll(parts.join(' > ')).length === 1) return parts.join(' > '); } catch (_) { /* keep going */ }
    }
    return parts.join(' > ');
  };

  const add = (rule, severity, el, rect, measure, reason) => {
    const selector = selectorOf(el);
    const key = rule + '|' + selector;
    if (seen.has(key)) return;
    seen.add(key);
    const x = Math.max(0, rect.left);
    const y = Math.max(0, rect.top);
    findings.push({
      rule, severity, selector, measure, reason,
      rect: { x: r1(x), y: r1(y), width: r1(Math.max(1, Math.min(VW, rect.right) - x)), height: r1(Math.max(1, Math.min(VH, rect.bottom) - y)) },
    });
  };

  /** The padding box of an element: where its children are clipped. */
  const paddingBox = (el) => {
    const r = el.getBoundingClientRect();
    const s = css(el);
    return { left: r.left + px(s.borderLeftWidth), right: r.right - px(s.borderRightWidth), top: r.top + px(s.borderTopWidth), bottom: r.bottom - px(s.borderBottomWidth) };
  };
  const hides = (v) => v === 'hidden' || v === 'clip';
  /**
   * Does `clipper` clip `el`? Not when a fixed element or an absolutely positioned one
   * whose containing block is outside the clipper lies between them.
   */
  const clips = (clipper, el) => {
    for (let e = el; e && e !== clipper; e = e.parentElement) {
      const pos = css(e).position;
      if (pos === 'fixed') return false;
      if (pos === 'absolute') {
        let contained = false;
        for (let p = e.parentElement; p; p = p.parentElement) {
          const ps = css(p);
          const holds = ps.position !== 'static' || ps.transform !== 'none' || ps.contain.includes('paint') || ps.contain.includes('layout');
          if (p === clipper) { contained = holds; break; }
          if (holds) { contained = true; break; }
        }
        if (!contained) return false;
      }
    }
    return true;
  };
  /**
   * For each axis, the nearest ancestor that clips `el` in it, when that one hides its
   * overflow. A scroll container in between means the user scrolls to the rest: no cut.
   */
  const clipperOf = (el) => {
    const out = { x: null, y: null, scrollX: false };
    let doneX = false;
    let doneY = false;
    for (let a = el.parentElement; a && !(doneX && doneY); a = a.parentElement) {
      const s = css(a);
      const ox = s.overflowX !== 'visible';
      const oy = s.overflowY !== 'visible';
      if (!(ox || oy) || !clips(a, el)) continue;
      if (ox && !doneX) { doneX = true; if (hides(s.overflowX)) out.x = a; else out.scrollX = true; }
      if (oy && !doneY) { doneY = true; if (hides(s.overflowY)) out.y = a; }
    }
    return out.x || out.y || out.scrollX ? out : null;
  };

  /** Has text, a picture, a control or generated content of its own or inside. */
  const holds = (el) => {
    if (REPLACED.has(el.tagName.toUpperCase())) return true;
    if (el.textContent && el.textContent.trim()) return true;
    if (pseudo(el)) return true;
    for (const c of el.querySelectorAll('*')) {
      if (REPLACED.has(c.tagName.toUpperCase()) || pseudo(c)) return true;
    }
    return false;
  };
  /** Paints a border, a background or a shadow that shows against what is under it. */
  const drawn = (el, r) => {
    const s = css(el);
    if (s.backgroundImage !== 'none' || s.maskImage !== 'none' || (s.webkitMaskImage && s.webkitMaskImage !== 'none')) return 'image';
    const under = el.parentElement ? backdrop(el.parentElement, r.left + r.width / 2, r.top + r.height / 2) : [255, 255, 255, 1];
    const bg = rgba(s.backgroundColor);
    if (bg[3] > 0.05 && (!under || differs(over(bg, under), under))) return 'background';
    for (const side of ['Top', 'Right', 'Bottom', 'Left']) {
      const w = px(s[`border${side}Width`]);
      const st = s[`border${side}Style`];
      const c = rgba(s[`border${side}Color`]);
      if (w > 0 && st !== 'none' && st !== 'hidden' && c[3] > 0.05 && (!under || differs(over(c, under), under))) return 'border';
    }
    if (s.boxShadow && s.boxShadow !== 'none') return 'shadow';
    return null;
  };

  // ---- the elements --------------------------------------------------------------------
  const all = [root, ...root.querySelectorAll('*')].filter((el) => !SKIP.has(el.tagName.toUpperCase()) && !isSvgInside(el) && !el.closest('head'));
  const live = all.filter((el) => visible(el));
  const rects = new Map(live.map((el) => [el, el.getBoundingClientRect()]));
  // A box of a pixel or two is text for screen readers or a hairline, never shown content.
  const shown = live.filter((el) => { const r = rects.get(el); return inView(r) && r.width > 2 && r.height > 2; });
  const modal = [...document.querySelectorAll('dialog[open], [aria-modal="true"]')].filter((d) => visible(d)).pop() || null;

  // ---- page scroll and the window ------------------------------------------------------
  const html = document.documentElement;
  const body = document.body || html;
  const se = document.scrollingElement || html;
  const pageScrollsX = !(hides(css(html).overflowX) || (hides(css(body).overflowX) && css(html).overflowX === 'visible'));
  const pageScrollsY = !(hides(css(html).overflowY) || (hides(css(body).overflowY) && css(html).overflowY === 'visible'));
  const wide = se.scrollWidth - se.clientWidth;
  if (wide > 1 && pageScrollsX) {
    // The outermost elements that stick out on the right make it.
    const inBox = (el) => { for (let a = el.parentElement; a && a !== body && a !== html; a = a.parentElement) if (css(a).overflowX !== 'visible' && clips(a, el)) return true; return false; };
    const out = live.filter((el) => rects.get(el).right > se.clientWidth + 1 && el !== html && el !== body && css(el).position !== 'fixed' && !inBox(el))
      .filter((el, _, list) => !list.some((o) => o !== el && o.contains(el)));
    const culprit = out[0] || body;
    const r = rects.get(culprit) || culprit.getBoundingClientRect();
    add('page_scroll', 'error', culprit, r, `${Math.round(wide)}px`, `The page scrolls sideways by ${Math.round(wide)}px: ${selectorOf(culprit)} reaches ${Math.round(r.right)}px in a ${se.clientWidth}px wide window.`);
  }
  const tall = se.scrollHeight - se.clientHeight;
  if (tall > 4 && !pageScrollsY) {
    add('no_scroll', 'error', hides(css(html).overflowY) ? html : body, { left: 0, top: 0, right: VW, bottom: VH }, `${Math.round(tall)}px`, `The page is ${Math.round(tall)}px taller than the window and cannot scroll (overflow hidden on ${hides(css(html).overflowY) ? 'html' : 'body'}).`);
  }

  // ---- containers that cannot scroll ---------------------------------------------------
  const stuck = new Set();
  for (const a of shown) {
    if (a === html || a === body) continue;
    const s = css(a);
    if (!hides(s.overflowY) || s.webkitLineClamp !== 'none' && s.webkitLineClamp !== '' || s.textOverflow === 'ellipsis') continue;
    const r = rects.get(a);
    if (r.height < 40 || a.clientHeight < 40) continue;
    const hidden = a.scrollHeight - a.clientHeight;
    if (hidden <= 4) continue;
    const box = paddingBox(a);
    // Something that holds content is below the bottom edge, and something is shown.
    let below = null;
    let shownInside = false;
    for (const d of a.querySelectorAll('*')) {
      const dr = rects.get(d);
      if (!dr || !clips(a, d)) continue;
      // Below a scroll container on the way, the user scrolls to it.
      let between = false;
      for (let p = d.parentElement; p && p !== a; p = p.parentElement) if (css(p).overflowY !== 'visible' && clips(p, d)) { between = true; break; }
      if (between) continue;
      const content = directText(d) || REPLACED.has(d.tagName.toUpperCase()) || d.matches(INTERACTIVE);
      if (!content) continue;
      if (dr.bottom > box.bottom + 4) below = below || d;
      if (dr.top < box.bottom && dr.bottom > box.top) shownInside = true;
    }
    if (below && shownInside) {
      stuck.add(a);
      add('no_scroll', 'error', a, r, `${Math.round(hidden)}px`, `${selectorOf(a)} holds ${Math.round(hidden)}px more than it shows and cannot scroll (overflow-y: ${s.overflowY}); ${selectorOf(below)} is hidden below its edge.`);
    }
  }

  // ---- clipped elements ----------------------------------------------------------------
  const clipped = new Set();
  for (const el of shown) {
    if (el === html || el === body) continue;
    const content = directText(el) || REPLACED.has(el.tagName.toUpperCase()) || el.matches(INTERACTIVE);
    if (!content) continue;
    if ([...clipped].some((c) => c.contains(el))) continue;
    const r = rects.get(el);
    const c = clipperOf(el);
    const edges = { left: -Infinity, right: Infinity, top: -Infinity, bottom: Infinity };
    const usable = (a) => {
      if (!a || stuck.has(a)) return false;
      const cs = css(a);
      if (cs.textOverflow === 'ellipsis' || (cs.webkitLineClamp !== 'none' && cs.webkitLineClamp !== '')) return false;
      const cr = rects.get(a) || a.getBoundingClientRect();
      return cr.width > 2 && cr.height > 2;
    };
    if (c && usable(c.x)) { const b = paddingBox(c.x); edges.left = b.left; edges.right = b.right; }
    if (c && usable(c.y)) { const b = paddingBox(c.y); edges.top = b.top; edges.bottom = b.bottom; }
    if (!c && !pageScrollsX && css(el).position !== 'fixed') { edges.left = 0; edges.right = VW; }
    const cutX = Math.max(edges.left - r.left, r.right - edges.right);
    const cutY = Math.max(edges.top - r.top, r.bottom - edges.bottom);
    const cut = Math.max(cutX, cutY);
    const by = c ? selectorOf((cutX >= cutY ? c.x : c.y) || c.x || c.y) : 'the window';
    // Fully outside is hidden on purpose (an off-canvas menu); partly outside is the bug.
    const seenPart = Math.min(r.right, edges.right) - Math.max(r.left, edges.left) > 0 && Math.min(r.bottom, edges.bottom) - Math.max(r.top, edges.top) > 0;
    if (cut > 1.5 && seenPart) {
      clipped.add(el);
      add('clipped', 'error', el, r, `${Math.round(cut)}px`, `${selectorOf(el)} is cut by ${Math.round(cut)}px at the edge of ${by}, which hides its overflow.`);
    }
  }

  // ---- text cut off with no ellipsis and no tooltip ------------------------------------
  for (const el of shown) {
    if (!directText(el) || clipped.has(el)) continue;
    const s = css(el);
    if (s.display.startsWith('inline') && s.display !== 'inline-block' && s.display !== 'inline-flex') continue;
    const cutX = hides(s.overflowX) && el.scrollWidth > el.clientWidth + 1 && s.textOverflow !== 'ellipsis';
    const clamp = s.webkitLineClamp !== 'none' && s.webkitLineClamp !== '';
    const cutY = hides(s.overflowY) && !clamp && el.scrollHeight > el.clientHeight + 2 && !stuck.has(el) && el.clientHeight < 40;
    if ((cutX || cutY) && !tooltip(el)) {
      const lost = cutX ? el.scrollWidth - el.clientWidth : el.scrollHeight - el.clientHeight;
      add('text_cut', 'error', el, rects.get(el), `${Math.round(lost)}px`, `The text of ${selectorOf(el)} is cut off by ${Math.round(lost)}px with no ellipsis and no tooltip.`);
    }
  }

  // ---- contrast ------------------------------------------------------------------------
  for (const el of shown) {
    const node = directText(el);
    if (!node || disabled(el)) continue;
    const s = css(el);
    if (s.webkitBackgroundClip === 'text' || s.backgroundClip === 'text' || (s.webkitTextFillColor && rgba(s.webkitTextFillColor)[3] === 0)) continue;
    const tr = textRect(node).find((q) => inView(q));
    if (!tr) continue;
    const bg = backdrop(el, Math.min(VW - 1, Math.max(0, tr.left + tr.width / 2)), Math.min(VH - 1, Math.max(0, tr.top + tr.height / 2)));
    if (!bg) continue;
    const fill = rgba(s.webkitTextFillColor && s.webkitTextFillColor !== s.color ? s.webkitTextFillColor : s.color);
    const fg = over([fill[0], fill[1], fill[2], fill[3] * opacity(el)], bg);
    const size = px(s.fontSize);
    const large = size >= 24 || (size >= 18.66 && px(s.fontWeight) >= 700);
    const need = large ? 3 : 4.5;
    const got = ratio(fg, bg);
    if (got < need - 0.005) {
      add('contrast', got < (large ? 2 : 3) ? 'error' : 'warning', el, tr, `${got.toFixed(2)}:1`, `Text of ${selectorOf(el)} has a contrast of ${got.toFixed(2)}:1, below the ${need}:1 of WCAG AA for ${large ? 'large' : 'normal'} text (${size}px).`);
    }
  }

  // ---- controls: size and overlap ------------------------------------------------------
  // A dialog, a menu, a popover, a fixed bar or a panel stacked above the rest with a
  // z-index: what it covers is covered on purpose.
  const layerOf = (el) => {
    for (let a = el; a && a !== body; a = a.parentElement) {
      if (a.matches('dialog, [role=dialog], [role=menu], [role=listbox], [role=tooltip], :popover-open')) return a;
      const st = css(a);
      if (st.position === 'fixed' || (st.position !== 'static' && st.zIndex !== 'auto')) return a;
    }
    return null;
  };
  const targets = shown.filter((el) => el.matches(INTERACTIVE) && !disabled(el) && !(modal && !modal.contains(el)) && !el.closest('[aria-hidden="true"]'));
  const center = (r) => [r.left + r.width / 2, r.top + r.height / 2];
  const small = (r) => r.width < 23.95 || r.height < 23.95;
  const distToRect = (x, y, r) => Math.hypot(Math.max(r.left - x, 0, x - r.right), Math.max(r.top - y, 0, y - r.bottom));
  for (const t of targets) {
    const r = rects.get(t);
    if (!small(r)) continue;
    const s = css(t);
    // Inline in a sentence: WCAG exempts it.
    if (s.display === 'inline' && t.parentElement && [...t.parentElement.childNodes].some((n) => n.nodeType === 3 && n.textContent.trim())) continue;
    const [cx, cy] = center(r);
    const crowded = targets.find((o) => {
      if (o === t || o.contains(t) || t.contains(o)) return false;
      const or = rects.get(o);
      if (small(or)) { const [ox, oy] = center(or); return Math.hypot(cx - ox, cy - oy) < 24; }
      return distToRect(cx, cy, or) < 12;
    });
    if (crowded) {
      add('tap_target', 'warning', t, r, `${r1(r.width)}x${r1(r.height)}px`, `${selectorOf(t)} is ${r1(r.width)}x${r1(r.height)}px, smaller than 24px, and ${selectorOf(crowded)} is within its 24px circle.`);
    }
  }
  /** The part of an element its scrolling and clipping ancestors and the window show. */
  const seenRect = (el) => {
    const r = rects.get(el);
    let [l, t, rr, b] = [Math.max(0, r.left), Math.max(0, r.top), Math.min(VW, r.right), Math.min(VH, r.bottom)];
    for (let a = el.parentElement; a && a !== html; a = a.parentElement) {
      const as = css(a);
      if ((as.overflowX === 'visible' && as.overflowY === 'visible') || !clips(a, el)) continue;
      const pb = paddingBox(a);
      if (as.overflowX !== 'visible') { l = Math.max(l, pb.left); rr = Math.min(rr, pb.right); }
      if (as.overflowY !== 'visible') { t = Math.max(t, pb.top); b = Math.min(b, pb.bottom); }
    }
    return rr - l > 1 && b - t > 1 ? { left: l, top: t, right: rr, bottom: b, width: rr - l, height: b - t } : null;
  };
  for (const t of targets) {
    const r = rects.get(t);
    const part = seenRect(t);
    if (!part) continue;
    const [cx, cy] = center(part);
    const hit = document.elementFromPoint(cx, cy);
    if (!hit || hit === t || t.contains(hit) || hit.contains(t)) continue;
    const other = hit.closest(INTERACTIVE);
    if (!other || other === t || other.contains(t) || t.contains(other)) continue;
    if (layerOf(other) !== layerOf(t)) continue;
    // Content scrolled under a sticky or fixed bar is not a layout bug.
    const pinned = (e) => { for (let a = e; a && a !== body; a = a.parentElement) { const p = css(a).position; if (p === 'sticky' || p === 'fixed') return a; } return null; };
    const bar = pinned(other);
    if (bar && !bar.contains(t) && !pinned(t)) continue;
    // Content of a scrolling list that passes under something outside the list (a
    // composer, a footer) is covered by design while it scrolls.
    const scroller = (e) => { for (let a = e.parentElement; a && a !== html; a = a.parentElement) { const st = css(a); if (/(auto|scroll)/.test(st.overflowY + st.overflowX)) return a; } return null; };
    const sc = scroller(t);
    if (sc && !sc.contains(other)) continue;
    const or = other.getBoundingClientRect();
    const w = Math.min(r.right, or.right) - Math.max(r.left, or.left);
    const h = Math.min(r.bottom, or.bottom) - Math.max(r.top, or.top);
    if (w < 2 || h < 2) continue;
    add('overlap', 'error', t, r, `${r1(w)}x${r1(h)}px`, `${selectorOf(t)} is covered at its center by ${selectorOf(other)} (they overlap by ${r1(w)}x${r1(h)}px).`);
  }

  // ---- empty boxes ---------------------------------------------------------------------
  const NOT_EMPTY_ROLES = /^(separator|progressbar|meter|img|presentation|none|slider|scrollbar|status)$/;
  for (const el of shown) {
    if (el === html || el === body || REPLACED.has(el.tagName.toUpperCase()) || el.tagName === 'TD' || el.tagName === 'TH') continue;
    const r = rects.get(el);
    if (r.width < 12 || r.height < 12) continue;
    if (holds(el)) continue;
    if (el.closest('[aria-hidden="true"], [aria-busy="true"], [role=progressbar], [role=meter]') || NOT_EMPTY_ROLES.test(el.getAttribute('role') || '')) continue;
    if (el.matches(INTERACTIVE) && (el.hasAttribute('aria-label') || el.hasAttribute('title'))) continue;
    // A spinner or a skeleton is animated; a marker that lets clicks through is decoration.
    if (el.getAnimations().length || css(el).animationName !== 'none' || css(el).pointerEvents === 'none') continue;
    // A scroll area with more to scroll than it shows holds content drawn elsewhere (a
    // terminal, a virtual list).
    if (/(auto|scroll)/.test(css(el).overflowY + css(el).overflowX) && (el.scrollHeight > el.clientHeight + 1 || el.scrollWidth > el.clientWidth + 1)) continue;
    // A backdrop under content stacked above it (a canvas, a picture) is not empty.
    const mid = document.elementsFromPoint(r.left + r.width / 2, r.top + r.height / 2);
    const at = mid.indexOf(el);
    if (at > 0 && mid.slice(0, at).some((e) => !el.contains(e) && (REPLACED.has(e.tagName.toUpperCase()) || directText(e)))) continue;
    // The innermost drawn box only: a drawn child is what the parent holds.
    const how = drawn(el, r);
    if (!how) continue;
    if ([...el.querySelectorAll('*')].some((c) => rects.has(c) && drawn(c, rects.get(c)))) continue;
    if (how === 'image') continue;
    add('empty_box', 'warning', el, r, `${r1(r.width)}x${r1(r.height)}px`, `${selectorOf(el)} draws a ${how} (${r1(r.width)}x${r1(r.height)}px) with nothing inside.`);
  }

  // ---- grids ---------------------------------------------------------------------------
  // Items are placed on the grid's own tracks, as laid out: each item covers the cells
  // its box spans. A row that only empty items take is a gap; a free cell in a row
  // before the last, while auto-placed items went on below, is a hole.
  const tracksOf = (list, start, gap) => {
    const sizes = list === 'none' ? [] : list.split(' ').filter((v) => /^[\d.]+px$/.test(v)).map(px);
    const out = [];
    let at = start;
    for (const size of sizes) { out.push([at, at + size]); at += size + gap; }
    return out;
  };
  const covers = (lo, hi, [a, b]) => {
    // An empty item or an empty track: the item's middle is in the track.
    if (b - a < 1 || hi - lo < 1) { const mid = (lo + hi) / 2; return mid >= a - 0.5 && mid <= b + 0.5; }
    return Math.min(hi, b) - Math.max(lo, a) > Math.min(b - a, hi - lo) / 2;
  };
  for (const gr of shown) {
    const s = css(gr);
    if (s.display !== 'grid' && s.display !== 'inline-grid') continue;
    const kids = [...gr.children].filter((k) => css(k).display !== 'none' && css(k).display !== 'contents' && !['absolute', 'fixed'].includes(css(k).position));
    if (kids.length < 2) continue;
    const box = paddingBox(gr);
    const cols = tracksOf(s.gridTemplateColumns, box.left + px(s.paddingLeft), px(s.columnGap));
    const rows = tracksOf(s.gridTemplateRows, box.top + px(s.paddingTop), px(s.rowGap));
    if (rows.length < 2 || !cols.length) continue;
    const placed = kids.map((k) => {
      const kr = k.getBoundingClientRect();
      const c = cols.map((t, i) => (covers(kr.left, kr.right, t) ? i : -1)).filter((i) => i >= 0);
      const r = rows.map((t, i) => (covers(kr.top, kr.bottom, t) ? i : -1)).filter((i) => i >= 0);
      return { k, kr, c, r };
    }).filter((p) => p.c.length && p.r.length);
    const empty = (k, kr) => !holds(k) && !drawn(k, kr) && ![...k.querySelectorAll('*')].some((c) => rects.has(c) && drawn(c, rects.get(c)));
    const emptyRow = rows.map((_, i) => {
      const inRow = placed.filter((p) => p.r.includes(i));
      return inRow.length > 0 && inRow.every((p) => empty(p.k, p.kr));
    });
    emptyRow.forEach((isEmpty, i) => {
      if (!isEmpty) return;
      const p = placed.find((q) => q.r.includes(i));
      const gap = rows[i][1] - rows[i][0] + px(s.rowGap);
      if (gap >= 4) add('grid', 'warning', p.k, { left: box.left, right: box.right, top: rows[i][0] - px(s.rowGap) / 2, bottom: rows[i][1] + px(s.rowGap) / 2 }, `${Math.round(gap)}px`, `${selectorOf(p.k)} holds nothing but takes a row of the grid ${selectorOf(gr)}, leaving a ${Math.round(gap)}px gap.`);
    });
    // Placed on a line by the author, not auto-placed: a span alone is still auto-placed.
    const fixed = (v) => v !== 'auto' && !v.startsWith('span');
    const explicit = kids.some((k) => fixed(css(k).gridColumnStart) || fixed(css(k).gridRowStart));
    if (explicit || s.gridAutoFlow.includes('dense') || s.gridAutoFlow.includes('column') || s.gridTemplateAreas !== 'none') continue;
    const lastRow = Math.max(...placed.map((p) => Math.max(...p.r)));
    for (let i = 0; i < lastRow; i++) {
      const used = new Set(placed.filter((p) => p.r.includes(i)).flatMap((p) => p.c));
      const free = cols.length - used.size;
      if (free <= 0 || used.size === 0) continue;
      const next = placed.find((p) => Math.min(...p.r) === i + 1);
      if (!next) continue;
      add('grid', 'warning', next.k, next.kr, `${free} col`, `The grid ${selectorOf(gr)} leaves ${free} free cell(s) in row ${i + 1} of ${rows.length} while ${selectorOf(next.k)} went on to the next row.`);
    }
  }

  // ---- text centered on its icon -------------------------------------------------------
  const metrics = new Map();
  const fontMetrics = (s) => {
    const font = `${s.fontStyle} ${s.fontWeight} ${s.fontSize} ${s.fontFamily}`;
    if (metrics.has(font)) return metrics.get(font);
    g.font = font;
    const m = g.measureText('H');
    const out = { cap: m.actualBoundingBoxAscent, ascent: m.fontBoundingBoxAscent, descent: m.fontBoundingBoxDescent };
    metrics.set(font, out);
    return out;
  };
  const iconOf = (el) => {
    const tag = el.tagName.toUpperCase();
    if (tag === 'SVG' || tag === 'IMG') return el;
    if (el.children.length === 1 && !directText(el) && ['SVG', 'IMG'].includes(el.children[0].tagName.toUpperCase())) return el.children[0];
    return null;
  };
  for (const p of shown) {
    const s = css(p);
    if (!(s.display.includes('flex') || s.display.includes('grid') || s.display.startsWith('inline') || s.display === 'block')) continue;
    let icon = null;
    let text = null;
    let textEl = p;
    let iconOwner = null;
    for (const c of p.childNodes) {
      if (c.nodeType === 3 && c.textContent.trim()) { if (!text) { text = c; textEl = p; } continue; }
      if (c.nodeType !== 1 || !rects.has(c)) continue;
      const ic = iconOf(c);
      if (ic && !icon) { icon = ic; iconOwner = c; continue; }
      // A text-only child: a label span.
      if (!text && c.children.length === 0 && c.textContent.trim()) { text = [...c.childNodes].find((n) => n.nodeType === 3 && n.textContent.trim()); textEl = c; }
    }
    if (!icon || !text) continue;
    if (textEl !== p && textEl.nextElementSibling !== iconOwner && iconOwner.nextElementSibling !== textEl) continue;
    const ir = icon.getBoundingClientRect();
    const lines = textRect(text);
    if (lines.length !== 1 || ir.width < 8 || ir.height < 8) continue;
    const tr = lines[0];
    const ts = css(textEl);
    const size = px(ts.fontSize);
    if (ir.height > size * 3 || ir.height < size * 0.6) continue;
    // Same row: their boxes overlap vertically.
    if (Math.min(ir.bottom, tr.bottom) - Math.max(ir.top, tr.top) < Math.min(ir.height, tr.height) / 2) continue;
    const m = fontMetrics(ts);
    if (!m.ascent || !m.cap) continue;
    // Chrome rounds the ascent and descent of a font to whole pixels and puts the baseline
    // that far below the top of the text box.
    const [a, d] = [Math.round(m.ascent), Math.round(m.descent)];
    const baseline = Math.abs(tr.height - (a + d)) <= 1 ? tr.top + a : tr.top + m.ascent * (tr.height / (m.ascent + m.descent));
    const capMid = baseline - m.cap / 2;
    const iconMid = ir.top + ir.height / 2;
    const off = r1(capMid - iconMid);
    if (Math.abs(off) >= 1) {
      const box = { left: Math.min(ir.left, tr.left), right: Math.max(ir.right, tr.right), top: Math.min(ir.top, tr.top), bottom: Math.max(ir.bottom, tr.bottom) };
      add('icon_text', 'warning', textEl === p ? p : textEl, box, `${off > 0 ? '+' : ''}${off}px`, `The text of ${selectorOf(textEl)} sits ${Math.abs(off)}px ${off > 0 ? 'below' : 'above'} the center of its icon (cap height center ${r1(capMid)}px, icon center ${r1(iconMid)}px).`);
    }
  }

  return { findings, width: VW, height: VH };
}
