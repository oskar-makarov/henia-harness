// Puts text into the composer of the open session from elsewhere: the palette, a dictation.

type Listener = (text: string, mode: 'append' | 'replace') => void;
const listeners = new Set<Listener>();

export function insertIntoComposer(text: string, mode: 'append' | 'replace' = 'append') {
  listeners.forEach((l) => l(text, mode));
}

export function onComposerInsert(listener: Listener): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}
