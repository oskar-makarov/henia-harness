import { expect, it } from 'vitest';
import { webLink } from './links';

it('lets only web addresses out of the app', () => {
  expect(webLink('https://expo.dev/builds/21?x=1#top')).toBe('https://expo.dev/builds/21?x=1#top');
  expect(webLink('http://localhost:3000')).toBe('http://localhost:3000/');
  // Quotes and spaces are escaped before the shell sees them.
  expect(webLink('https://a.dev/x" y')).toBe('https://a.dev/x%22%20y');
  for (const bad of ['javascript:alert(1)', 'file:///C:/x.exe', 'ms-settings:privacy', 'docs/a.md', '#top', '', null, 7]) expect(webLink(bad)).toBeNull();
});
