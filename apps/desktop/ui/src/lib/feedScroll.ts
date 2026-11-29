// Sending a message deliberately returns its conversation to the latest messages.
const listeners = new Set<(sessionId: string) => void>();

export function followFeed(sessionId: string) {
  listeners.forEach((listener) => listener(sessionId));
}

export function onFollowFeed(listener: (sessionId: string) => void) {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

/**
 * Brings what the session waits on, a question or a permission (its subagents' too), into
 * view once its feed shows it, and puts the focus on the first answer. Opening a session
 * that needs you lands on the question, not where the conversation was left.
 */
export function revealWaiting(sessionId: string) {
  if (typeof document === 'undefined' || typeof requestAnimationFrame === 'undefined') return;
  const until = Date.now() + 3000;
  const look = () => {
    const cards = document.querySelectorAll<HTMLElement>(`.feed[data-sid="${CSS.escape(sessionId)}"] .perm`);
    const card = cards[cards.length - 1];
    if (card) {
      card.scrollIntoView({ block: 'center' });
      card.querySelector<HTMLElement>('.perm-f button')?.focus({ preventScroll: true });
      return;
    }
    if (Date.now() < until) requestAnimationFrame(look);
  };
  requestAnimationFrame(look);
}
