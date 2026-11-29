/** Только ссылки на файлы. Веб-ссылки открываются прежним способом. */
export function documentPath(href: string): string | null {
  let path = href.trim();
  if (!path || path.startsWith('#') || path.startsWith('//')) return null;
  if (/^file:\/\//i.test(path)) {
    if (!/^file:\/\/\//i.test(path)) return null;
    path = path.slice(7).replace(/^\/([a-z]:\/)/i, '$1');
  } else if (/^sandbox:\//i.test(path)) path = path.slice(8);
  else if (/^[a-z][a-z\d+.-]*:/i.test(path) && !/^[a-z]:[\\/]/i.test(path)) return null;
  path = path.replace(/#.*$/, '');
  try { path = decodeURIComponent(path); } catch { return null; }
  if ([...path].some((char) => char.charCodeAt(0) < 32)) return null;
  path = path.replace(/:\d+(?::\d+)?$/, '');
  return /[\\/]|\.[a-z\d]+$/i.test(path) || /^(readme|license|licence|changelog|authors|notice)$/i.test(path) ? path : null;
}

export function inlineDocumentPath(text: string): string | null {
  if (/^\/[a-z][a-z\d_-]*$/.test(text.trim())) return null;
  return documentPath(text);
}

export function resolveDocumentPath(path: string, root: string, from?: string): string {
  if (/^(?:[a-z]:[\\/]|\/|\\\\)/i.test(path)) return path;
  const base = from ? from.replace(/[\\/][^\\/]*$/, '') : root;
  return `${base.replace(/[\\/]+$/, '')}/${path}`;
}
