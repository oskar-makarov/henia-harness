import { spawn } from 'node:child_process';
import { expect, it } from 'vitest';
import { stopTestProcess } from '../e2e/process';

it('stops a real test process and accepts cleanup after it has already been signalled', async () => {
  const child = spawn(process.execPath, ['-e', 'process.stdout.write("ready");setInterval(()=>{},1000)'], { stdio: ['ignore', 'pipe', 'ignore'], windowsHide: true });
  try {
    await new Promise<void>((resolve, reject) => { child.stdout!.once('data', () => resolve()); child.once('error', reject); });
    await stopTestProcess(child);
    expect(child.exitCode !== null || child.signalCode !== null).toBe(true);
    await stopTestProcess(child);
    await stopTestProcess(undefined);
  } finally { if (child.exitCode === null && child.signalCode === null) child.kill(); }
}, 15_000);

it('accepts a real child exiting at the same time cleanup starts', async () => {
  const child = spawn(process.execPath, ['-e', 'process.stdout.write("ready");setInterval(()=>{},1000)'], { stdio: ['ignore', 'pipe', 'ignore'], windowsHide: true });
  await new Promise<void>((resolve, reject) => { child.stdout!.once('data', () => resolve()); child.once('error', reject); });
  child.kill();
  await stopTestProcess(child);
  expect(() => process.kill(child.pid!, 0)).toThrow();
}, 15_000);
