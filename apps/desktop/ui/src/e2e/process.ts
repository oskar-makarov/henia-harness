import { spawn, type ChildProcess } from 'node:child_process';

/** Stop only the process tree this test started. A signalled process has a null
 * exitCode too: waiting for a second exit event would never finish. */
export async function stopTestProcess(child: ChildProcess | undefined): Promise<void> {
  if (!child || child.exitCode !== null || child.signalCode !== null || !child.pid) return;
  await new Promise<void>((resolve, reject) => {
    const timer = setTimeout(() => finish(new Error('The test process did not stop within 8 seconds.')), 8000);
    const exited = () => finish();
    function finish(error?: Error) {
      clearTimeout(timer);
      child!.removeListener('exit', exited);
      child!.removeListener('error', finish);
      if (error) reject(error); else resolve();
    }
    child.once('exit', exited);
    child.once('error', finish);
    if (process.platform === 'win32') {
      const killer = spawn('taskkill', ['/PID', String(child.pid), '/T', '/F'], { stdio: 'ignore', windowsHide: true });
      killer.once('error', finish);
      killer.once('exit', (code) => {
        if (!code || child.exitCode !== null || child.signalCode !== null) return;
        // The child can exit between the initial check and taskkill. Its Node exit
        // event can still be pending even though Windows has already removed the PID.
        try { process.kill(child!.pid!, 0); }
        catch (error) {
          if ((error as NodeJS.ErrnoException).code === 'ESRCH') { finish(); return; }
          finish(error as Error); return;
        }
        finish(new Error(`taskkill failed (${code}).`));
      });
    } else child.kill();
  });
}
