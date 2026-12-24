import { useEffect, useState } from 'react';
import { remoteClient, transport } from '../transport';
import { useApp } from '../state/store';

/** The words of a refused write, the same as in the core (`looks_denied` in sandbox.rs). */
const DENIED = [
  'access is denied', 'permission denied', 'access to the path', 'operation not permitted', 'read-only file system', 'eacces', 'eperm',
  'os error 5)', 'os error 13)', 'отказано в доступе', 'accès refusé', 'zugriff verweigert', 'acceso denegado', '拒绝访问', 'تم رفض الوصول',
];

/** What the core adds to such an output for the model. */
const NOTE = /\n?\[Henia: the isolation of commands is on\.[^\]]*\]\s*$/;

/** The output without the note for the model: the card says it in the user's language. */
export const withoutNote = (output: string) => output.replace(NOTE, '');

export const looksDenied = (output: string) => {
  const lower = output.toLowerCase();
  return DENIED.some((words) => lower.includes(words));
};

/** Whether a failed command may have failed because the project's commands are isolated. */
export function useIsolationHint(failed: boolean, output: string): boolean {
  const project = useApp((s) => s.projectPath);
  const ask = !remoteClient && failed && !!project && looksDenied(output);
  const [on, setOn] = useState(false);
  useEffect(() => {
    if (!ask) return;
    let live = true;
    transport.request({ type: 'GetSandbox', project_path: project }).then((r) => live && setOn(r.view.settings.enabled), () => undefined);
    return () => {
      live = false;
    };
  }, [ask, project]);
  return ask && on;
}
