import { expect, it } from 'vitest';
import { workspaceUrl } from './spaceUrl';

it('accepts hostnames and pasted URLs without duplicating the prefix', () => {
  expect(workspaceUrl(' work.example.com ')).toBe('https://work.example.com');
  expect(workspaceUrl('https://work.example.com/path')).toBe('https://work.example.com/path');
  expect(workspaceUrl('//work.example.com')).toBe('https://work.example.com');
  expect(workspaceUrl('http://localhost:41871')).toBe('http://localhost:41871');
  expect(workspaceUrl('work.example.com:443')).toBe('https://work.example.com:443');
  expect(workspaceUrl('')).toBe('');
});
