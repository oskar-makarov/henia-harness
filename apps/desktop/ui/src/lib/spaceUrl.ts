/** Keep the scheme visible while accepting either a hostname or a pasted full URL. */
export function workspaceUrl(value: string, scheme = 'https://'): string {
  const text = value.trim();
  if (!text) return '';
  return /^[a-z][a-z\d+.-]*:\/\//i.test(text) ? text : scheme + text.replace(/^\/\//, '');
}
