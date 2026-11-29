// Fetches the icon of every MCP catalog entry from the vendor's own site, at development
// time, into src/data/catalog-icons. Only the vendor's site is asked, plus the icon files its
// own pages point to (often on the vendor's CDN), never a favicon service. Each icon is kept
// small: an SVG, the largest PNG the site offers, or the largest frame of its favicon.ico
// as a PNG. Where each icon came from goes to
// src/data/catalog-icons/sources.json.
//
//   node scripts/catalog-icons.mjs            fetch icons that are missing
//   node scripts/catalog-icons.mjs --force    fetch all again
//   node scripts/catalog-icons.mjs notion exa fetch these entries only
//   node scripts/catalog-icons.mjs --shrink   only shrink the kept PNG files, no network
import { readFileSync, writeFileSync, existsSync, mkdirSync, readdirSync, unlinkSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { deflateSync, inflateSync } from 'node:zlib';
import { fileURLToPath } from 'node:url';

const ui = join(dirname(fileURLToPath(import.meta.url)), '..');
const out = join(ui, 'src/data/catalog-icons');
const catalog = JSON.parse(readFileSync(join(ui, 'src/data/mcp-catalog.json'), 'utf8'));
const argv = process.argv.slice(2);
const force = argv.includes('--force');
const only = argv.filter((a) => !a.startsWith('--'));
const MAX = 64 * 1024;
/** Kept PNGs are at most this wide: the card shows 22 CSS pixels, the sheet 28. */
const SIDE = 128;
/** Smaller than this would look blurred: the initials are shown instead. */
const MIN_SIDE = 24;
const UA = 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0 Safari/537.36';

mkdirSync(out, { recursive: true });
const sourcesFile = join(out, 'sources.json');
const sources = existsSync(sourcesFile) ? JSON.parse(readFileSync(sourcesFile, 'utf8')) : {};

const base = (host) => host.split('.').slice(-2).join('.');
const own = (url, domain) => {
  try {
    const u = new URL(url);
    const b = base(domain);
    return u.protocol === 'https:' && (u.hostname === b || u.hostname.endsWith(`.${b}`));
  } catch {
    return false;
  }
};

async function get(url, max) {
  const ctl = new AbortController();
  const timer = setTimeout(() => ctl.abort(), 12000);
  try {
    const r = await fetch(url, { headers: { 'user-agent': UA, accept: '*/*' }, redirect: 'follow', signal: ctl.signal });
    if (!r.ok) return null;
    const buf = Buffer.from(await r.arrayBuffer());
    if (buf.length > max) return null;
    return { url: r.url, type: (r.headers.get('content-type') ?? '').toLowerCase(), buf };
  } catch {
    return null;
  } finally {
    clearTimeout(timer);
  }
}

function attr(tag, name) {
  const m = tag.match(new RegExp(`\\s${name}\\s*=\\s*("([^"]*)"|'([^']*)'|([^\\s>]+))`, 'i'));
  return m ? (m[2] ?? m[3] ?? m[4] ?? '').replace(/&amp;/g, '&').trim() : null;
}

/** Icon links of a page, the sharpest kinds first. */
function links(html) {
  const found = [];
  for (const tag of html.match(/<link\b[^>]*>/gi) ?? []) {
    const rel = (attr(tag, 'rel') ?? '').toLowerCase().split(/\s+/);
    const href = attr(tag, 'href');
    if (!href || href.startsWith('data:') || !(rel.includes('icon') || rel.includes('apple-touch-icon') || rel.includes('apple-touch-icon-precomposed'))) continue;
    const size = Number((attr(tag, 'sizes') ?? '').split(/x/i)[0]) || 0;
    const svg = /\.svg(\?|$)/i.test(href) || /svg/.test(attr(tag, 'type') ?? '');
    const mask = rel.includes('mask-icon');
    if (mask) continue;
    found.push({ href, rank: svg ? 1000 : rel.some((r) => r.startsWith('apple-touch-icon')) ? 500 + Math.min(size || 180, 400) : Math.min(size, 400) });
  }
  return found.sort((a, b) => b.rank - a.rank).map((x) => x.href);
}

const isPng = (b) => b.length > 24 && b.readUInt32BE(0) === 0x89504e47;
const pngSize = (b) => (isPng(b) ? Math.min(b.readUInt32BE(16), b.readUInt32BE(20)) : 0);

const CRC = Array.from({ length: 256 }, (_, n) => {
  let c = n;
  for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
  return c >>> 0;
});
const crc = (buf) => {
  let c = 0xffffffff;
  for (const x of buf) c = CRC[(c ^ x) & 0xff] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
};
function chunk(type, data) {
  const head = Buffer.alloc(8);
  head.writeUInt32BE(data.length, 0);
  head.write(type, 4, 'ascii');
  const sum = Buffer.alloc(4);
  sum.writeUInt32BE(crc(Buffer.concat([head.subarray(4), data])), 0);
  return Buffer.concat([head, data, sum]);
}
/** An RGBA picture as a PNG file. */
function png(w, h, rgba) {
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(w, 0);
  ihdr.writeUInt32BE(h, 4);
  ihdr.set([8, 6, 0, 0, 0], 8);
  const raw = Buffer.alloc((w * 4 + 1) * h);
  for (let y = 0; y < h; y++) rgba.copy(raw, y * (w * 4 + 1) + 1, y * w * 4, (y + 1) * w * 4);
  return Buffer.concat([Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]), chunk('IHDR', ihdr), chunk('IDAT', deflateSync(raw, { level: 9 })), chunk('IEND', Buffer.alloc(0))]);
}
/** A BMP frame of an .ico (32, 24 bit, or 8, 4, 1 bit with a palette) as a PNG. */
function bmpPng(f) {
  if (f.length < 40) return null;
  const w = f.readInt32LE(4);
  const h = Math.abs(f.readInt32LE(8)) / 2;
  const bpp = f.readUInt16LE(14);
  if (!w || !h || ![1, 4, 8, 24, 32].includes(bpp)) return null;
  const hs = f.readUInt32LE(0);
  const colors = bpp <= 8 ? f.readUInt32LE(32) || 1 << bpp : 0;
  const pal = hs;
  const data = hs + colors * 4;
  const stride = Math.ceil((w * bpp) / 32) * 4;
  const maskStride = Math.ceil(w / 32) * 4;
  const maskAt = data + stride * h;
  if (maskAt > f.length) return null;
  const out = Buffer.alloc(w * h * 4);
  let anyAlpha = false;
  for (let y = 0; y < h; y++)
    for (let x = 0; x < w; x++) {
      const row = data + (h - 1 - y) * stride;
      const o = (y * w + x) * 4;
      if (bpp >= 24) {
        const p = row + x * (bpp / 8);
        out[o] = f[p + 2];
        out[o + 1] = f[p + 1];
        out[o + 2] = f[p];
        out[o + 3] = bpp === 32 ? f[p + 3] : 255;
        if (bpp === 32 && f[p + 3]) anyAlpha = true;
      } else {
        const bit = x * bpp;
        const i = (f[row + (bit >> 3)] >> (8 - bpp - (bit & 7))) & ((1 << bpp) - 1);
        out[o] = f[pal + i * 4 + 2];
        out[o + 1] = f[pal + i * 4 + 1];
        out[o + 2] = f[pal + i * 4];
        out[o + 3] = 255;
      }
    }
  if (!anyAlpha)
    for (let y = 0; y < h; y++)
      for (let x = 0; x < w; x++) {
        const bit = f[maskAt + (h - 1 - y) * maskStride + (x >> 3)] & (0x80 >> (x & 7));
        out[(y * w + x) * 4 + 3] = bit ? 0 : 255;
      }
  return png(w, h, out);
}

/** A non-interlaced 8 bit PNG as RGBA, or null for other kinds. */
function decodePng(b) {
  if (!isPng(b)) return null;
  let at = 8;
  let w = 0;
  let h = 0;
  let depth = 0;
  let type = 0;
  let interlace = 0;
  let pal = null;
  let trns = null;
  const idat = [];
  while (at + 8 <= b.length) {
    const len = b.readUInt32BE(at);
    const kind = b.toString('ascii', at + 4, at + 8);
    const data = b.subarray(at + 8, at + 8 + len);
    if (kind === 'IHDR') [w, h, depth, type, interlace] = [data.readUInt32BE(0), data.readUInt32BE(4), data[8], data[9], data[12]];
    else if (kind === 'PLTE') pal = data;
    else if (kind === 'tRNS') trns = data;
    else if (kind === 'IDAT') idat.push(data);
    else if (kind === 'IEND') break;
    at += 12 + len;
  }
  const chans = { 0: 1, 2: 3, 3: 1, 4: 2, 6: 4 }[type];
  if (depth !== 8 || interlace || !chans) return null;
  const raw = inflateSync(Buffer.concat(idat));
  const stride = w * chans;
  const px = Buffer.alloc(stride * h);
  for (let y = 0; y < h; y++) {
    const f = raw[y * (stride + 1)];
    const src = y * (stride + 1) + 1;
    for (let x = 0; x < stride; x++) {
      const a = x >= chans ? px[y * stride + x - chans] : 0;
      const up = y ? px[(y - 1) * stride + x] : 0;
      const c = y && x >= chans ? px[(y - 1) * stride + x - chans] : 0;
      const p = a + up - c;
      const pa = Math.abs(p - a);
      const pb = Math.abs(p - up);
      const pc = Math.abs(p - c);
      const pred = [0, a, up, (a + up) >> 1, pa <= pb && pa <= pc ? a : pb <= pc ? up : c][f];
      px[y * stride + x] = (raw[src + x] + pred) & 0xff;
    }
  }
  const out = Buffer.alloc(w * h * 4);
  for (let i = 0; i < w * h; i++) {
    const o = i * 4;
    if (type === 6) px.copy(out, o, i * 4, i * 4 + 4);
    else if (type === 2) [out[o], out[o + 1], out[o + 2], out[o + 3]] = [px[i * 3], px[i * 3 + 1], px[i * 3 + 2], 255];
    else if (type === 0) [out[o], out[o + 1], out[o + 2], out[o + 3]] = [px[i], px[i], px[i], 255];
    else if (type === 4) [out[o], out[o + 1], out[o + 2], out[o + 3]] = [px[i * 2], px[i * 2], px[i * 2], px[i * 2 + 1]];
    else {
      const k = px[i];
      [out[o], out[o + 1], out[o + 2], out[o + 3]] = [pal[k * 3], pal[k * 3 + 1], pal[k * 3 + 2], trns && k < trns.length ? trns[k] : 255];
    }
  }
  return { w, h, rgba: out };
}

/** A PNG no wider than SIDE, by averaging areas with premultiplied alpha. */
function shrinkPng(b) {
  const img = decodePng(b);
  if (!img || Math.max(img.w, img.h) <= SIDE) return b;
  const k = SIDE / Math.max(img.w, img.h);
  const W = Math.max(1, Math.round(img.w * k));
  const H = Math.max(1, Math.round(img.h * k));
  const out = Buffer.alloc(W * H * 4);
  for (let Y = 0; Y < H; Y++)
    for (let X = 0; X < W; X++) {
      const x0 = Math.floor((X * img.w) / W);
      const x1 = Math.max(x0 + 1, Math.floor(((X + 1) * img.w) / W));
      const y0 = Math.floor((Y * img.h) / H);
      const y1 = Math.max(y0 + 1, Math.floor(((Y + 1) * img.h) / H));
      let r = 0;
      let g = 0;
      let bl = 0;
      let a = 0;
      let n = 0;
      for (let y = y0; y < y1; y++)
        for (let x = x0; x < x1; x++) {
          const o = (y * img.w + x) * 4;
          const al = img.rgba[o + 3];
          r += img.rgba[o] * al;
          g += img.rgba[o + 1] * al;
          bl += img.rgba[o + 2] * al;
          a += al;
          n++;
        }
      const o = (Y * W + X) * 4;
      if (a) [out[o], out[o + 1], out[o + 2]] = [Math.round(r / a), Math.round(g / a), Math.round(bl / a)];
      out[o + 3] = Math.round(a / n);
    }
  const small = png(W, H, out);
  return small.length < b.length ? small : b;
}

/** The largest frame inside an .ico, as a PNG. */
function icoPng(b) {
  if (b.length < 6 || b.readUInt16LE(0) !== 0 || b.readUInt16LE(2) !== 1) return null;
  let best = null;
  for (let i = 0; i < b.readUInt16LE(4); i++) {
    const at = 6 + i * 16;
    if (at + 16 > b.length) break;
    const len = b.readUInt32LE(at + 8);
    const off = b.readUInt32LE(at + 12);
    const frame = b.subarray(off, off + len);
    const pic = isPng(frame) ? frame : bmpPng(frame);
    if (pic && (!best || pngSize(pic) > pngSize(best))) best = pic;
  }
  return best;
}

/** Drops the dark-scheme rules of an SVG favicon: the icon sits on a light tile in both themes. */
function lightSvg(text) {
  let s = text;
  for (;;) {
    const i = s.search(/@media[^{]*prefers-color-scheme\s*:\s*dark[^{]*\{/i);
    if (i < 0) break;
    let depth = 0;
    let j = s.indexOf('{', i);
    for (; j < s.length; j++) {
      if (s[j] === '{') depth++;
      else if (s[j] === '}' && --depth === 0) break;
    }
    s = s.slice(0, i) + s.slice(j + 1);
  }
  return s;
}

/** The icon as a file to keep: [extension, bytes, size in pixels], or null when it will not do. */
function usable(got) {
  const b = got.buf;
  const head = b.subarray(0, 600).toString('utf8').toLowerCase();
  if (head.includes('<svg') && !head.includes('<html')) {
    const text = b.toString('utf8');
    if (/<script|\son\w+\s*=/i.test(text)) return null;
    const svg = Buffer.from(lightSvg(text));
    return svg.length <= MAX ? ['svg', svg, 999] : null;
  }
  const pic = isPng(b) ? b : icoPng(b);
  if (!pic || pngSize(pic) < MIN_SIDE) return null;
  const small = shrinkPng(pic);
  return small.length <= MAX ? ['png', small, pngSize(pic)] : null;
}

async function iconOf(entry) {
  const domain = entry.domain;
  const pages = [`https://${domain}/`, ...(domain.startsWith('www.') ? [] : [`https://www.${domain}/`])];
  const tried = new Set();
  let best = null;
  // `linked`: the vendor's own page points to it, so it may sit on the vendor's CDN.
  const consider = async (url, linked = false) => {
    if (tried.has(url) || !(linked ? url.startsWith('https://') : own(url, domain))) return;
    tried.add(url);
    const got = await get(url, 1024 * 1024);
    if (process.env.ICON_DEBUG) console.log('  try', url, got ? `${got.buf.length} B` : 'failed');
    if (!got || !(linked || own(got.url, domain))) return;
    const icon = usable(got);
    if (icon && (!best || icon[2] > best.icon[2])) best = { icon, from: got.url };
  };
  for (const page of pages) {
    const got = await get(page, 2 * 1024 * 1024);
    if (got && own(got.url, domain)) {
      for (const href of links(got.buf.toString('utf8'))) {
        let url;
        try {
          url = new URL(href, got.url).href;
        } catch {
          continue;
        }
        await consider(url, true);
        if (best && best.icon[2] >= 64) return best;
      }
    }
    const root = got ? new URL(got.url).origin : new URL(page).origin;
    for (const path of ['/apple-touch-icon.png', '/apple-touch-icon-precomposed.png', '/apple-icon.png', '/icon.svg', '/favicon.svg', '/android-chrome-192x192.png', '/icon-192.png', '/favicon-196x196.png', '/favicon.ico']) {
      await consider(root + path);
      if (best && best.icon[2] >= 64) return best;
    }
    if (best && best.icon[2] >= 32) return best;
  }
  return best && best.icon[2] >= 16 ? best : null;
}

if (argv.includes('--shrink')) {
  for (const f of readdirSync(out).filter((x) => x.endsWith('.png'))) {
    const buf = readFileSync(join(out, f));
    const small = shrinkPng(buf);
    if (small !== buf) {
      writeFileSync(join(out, f), small);
      const id = f.slice(0, -4);
      if (sources[id]) sources[id].bytes = small.length;
      console.log(`${f.padEnd(28)} ${buf.length} -> ${small.length} B`);
    }
  }
  writeFileSync(sourcesFile, `${JSON.stringify(sources, null, 2)}
`);
  process.exit(0);
}
const todo = catalog.servers.filter((s) => s.domain && (!only.length || only.includes(s.id)));
const have = (id) => readdirSync(out).some((f) => f.startsWith(`${id}.`) && f !== 'sources.json');
const missed = [];
let next = 0;
async function worker() {
  while (next < todo.length) {
    const s = todo[next++];
    if (!force && have(s.id)) continue;
    const found = await iconOf(s);
    if (!found) {
      missed.push(`${s.id} (${s.domain})`);
      continue;
    }
    for (const f of readdirSync(out)) if (f.startsWith(`${s.id}.`)) unlinkSync(join(out, f));
    const [ext, buf, px] = found.icon;
    writeFileSync(join(out, `${s.id}.${ext}`), buf);
    sources[s.id] = { from: found.from, bytes: buf.length, px: ext === 'svg' ? 'svg' : px, fetched: new Date().toISOString().slice(0, 10) };
    console.log(`${s.id.padEnd(24)} ${ext} ${String(buf.length).padStart(6)} B  ${found.from}`);
  }
}
await Promise.all(Array.from({ length: 6 }, worker));
const ordered = Object.fromEntries(Object.entries(sources).sort(([a], [b]) => a.localeCompare(b)));
writeFileSync(sourcesFile, `${JSON.stringify(ordered, null, 2)}\n`);
if (missed.length) console.log(`\nNo icon, the letter badge stays: ${missed.join(', ')}`);
