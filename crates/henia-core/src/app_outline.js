// The outline `app_view` gives the model: the landmarks, headings, controls, pictures and
// text of the page in the window, each with a selector that finds it and its box, nested
// as on the page. Called as `(this function)({ selector, limit })`. With `json: true` it
// gives the same elements as objects, for the element tree of the web driver.
(opts) => {
  const VW = innerWidth;
  const VH = innerHeight;
  const root = (opts && opts.selector && document.querySelector(opts.selector)) || document.body || document.documentElement;
  const limit = (opts && opts.limit) || 250;
  const SKIP = new Set(['SCRIPT', 'STYLE', 'LINK', 'META', 'TEMPLATE', 'NOSCRIPT', 'HEAD', 'TITLE']);
  const ROLES = { A: 'link', BUTTON: 'button', SELECT: 'combobox', TEXTAREA: 'textbox', IMG: 'img', NAV: 'navigation', MAIN: 'main', HEADER: 'banner', FOOTER: 'contentinfo', ASIDE: 'complementary', DIALOG: 'dialog', FORM: 'form', TABLE: 'table', UL: 'list', OL: 'list', SUMMARY: 'button', LABEL: 'label', SVG: 'icon' };
  const clean = (t) => (t || '').replace(/\s+/g, ' ').trim();
  const cut = (t, n) => (t.length > n ? t.slice(0, n - 1) + '…' : t);
  const visible = (el) => !el.checkVisibility || el.checkVisibility({ opacityProperty: true, visibilityProperty: true });
  const selectorOf = (el) => {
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
  const roleOf = (el) => {
    const explicit = el.getAttribute('role');
    if (explicit) return explicit;
    const tag = el.tagName.toUpperCase();
    if (/^H[1-6]$/.test(tag)) return 'heading' + tag[1];
    if (tag === 'INPUT') return ['checkbox', 'radio', 'range', 'button', 'submit'].includes(el.type) ? el.type : 'textbox';
    if (tag === 'A' && !el.hasAttribute('href')) return null;
    return ROLES[tag] || null;
  };
  const ownText = (el) => clean([...el.childNodes].filter((n) => n.nodeType === 3).map((n) => n.textContent).join(' '));
  const nameOf = (el) => clean(el.getAttribute('aria-label') || el.getAttribute('alt') || el.getAttribute('title') || el.getAttribute('placeholder') || (el.matches('button, a, summary, label, [role=button], [role=tab], [role=link], [role=menuitem], [role=option], h1, h2, h3, h4, h5, h6') ? el.innerText : '') || '');
  const lines = [];
  const items = [];
  let offscreen = 0;
  let more = 0;
  const walk = (el, depth) => {
    if (SKIP.has(el.tagName.toUpperCase()) || !visible(el)) return;
    const r = el.getBoundingClientRect();
    const tag = el.tagName.toUpperCase();
    const role = roleOf(el);
    const text = ownText(el);
    const keep = (role && role !== 'icon') || (text && !el.closest('button, a, summary, label, [role=button], [role=tab], [role=link], [role=menuitem], [role=option], h1, h2, h3, h4, h5, h6')) || el.matches('[tabindex]:not([tabindex="-1"])');
    let next = depth;
    if (keep && r.width > 0 && r.height > 0) {
      const inView = r.right > 0 && r.bottom > 0 && r.left < VW && r.top < VH;
      if (!inView) offscreen++;
      else if (lines.length >= limit) more++;
      else {
        const name = cut(nameOf(el) || text, 70);
        const state = [el.disabled && 'disabled', el.checked && 'checked', el.getAttribute('aria-selected') === 'true' && 'selected', el.getAttribute('aria-expanded') === 'true' && 'expanded', el === document.activeElement && 'focused', 'value' in el && tag !== 'BUTTON' && tag !== 'LI' && el.value && el.type !== 'password' && `value="${cut(String(el.value), 40)}"`].filter(Boolean);
        lines.push(`${'  '.repeat(Math.min(depth, 8))}${role || 'text'}${name ? ` "${name}"` : ''}${state.length ? ` [${state.join(', ')}]` : ''} ${selectorOf(el)} @${Math.round(r.x)},${Math.round(r.y)} ${Math.round(r.width)}x${Math.round(r.height)}`);
        if (opts && opts.json) {
          const field = 'value' in el && tag !== 'BUTTON' && tag !== 'LI';
          items.push({ depth, role: role || 'text', name: nameOf(el), text: field ? '' : text, value: field && el.type !== 'password' ? String(el.value || '') : '', selector: selectorOf(el), x: r.x, y: r.y, w: r.width, h: r.height, disabled: !!el.disabled, checked: el.checked === true ? true : (el.type === 'checkbox' || el.type === 'radio' ? false : null), selected: el.getAttribute('aria-selected') === 'true', focused: el === document.activeElement, secret: el.type === 'password', field, clickable: el.matches('a[href], button, summary, label, select, input, textarea, [role=button], [role=link], [role=tab], [role=menuitem], [role=option], [role=checkbox], [role=switch], [onclick], [tabindex]:not([tabindex="-1"])') });
        }
      }
      next = depth + 1;
    }
    if (tag === 'SVG') return;
    for (const c of el.children) walk(c, next);
  };
  walk(root, 0);
  if (opts && opts.json) return { items, more, offscreen };
  if (more) lines.push(`(${more} more elements in the window not listed)`);
  if (offscreen) lines.push(`(${offscreen} elements outside the window: scroll to see them)`);
  return lines.join('\n');
}
