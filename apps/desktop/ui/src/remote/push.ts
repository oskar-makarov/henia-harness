// Web Push for the phone app. The computer sends the notifications itself, with no content:
// the service worker shows the text kept here. The subscription is told to the computer on
// every connection, since either side may have forgotten it.
import { t } from '../i18n';
import type { Transport } from '../protocol/types';
import { fromB64url } from './client';

/** `install`: iPhone and iPad allow notifications only to the app on the Home Screen. */
export type PushState = 'unsupported' | 'install' | 'denied' | 'off' | 'on';

/** Where the service worker reads the text of a notification (remote-public/sw.js). */
export const TEXT_CACHE = 'henia-push';
const TEXT_PATH = '/push-text';

let transport: Transport | null = null;
let publicKey: string | null = null;

const supported = () => 'serviceWorker' in navigator && 'PushManager' in window && 'Notification' in window;

function ios(): boolean {
  return /iPhone|iPad|iPod/.test(navigator.userAgent) || (/Macintosh/.test(navigator.userAgent) && navigator.maxTouchPoints > 1);
}
const standalone = () => window.matchMedia?.('(display-mode: standalone)').matches || (navigator as { standalone?: boolean }).standalone === true;

async function subscription(): Promise<PushSubscription | null> {
  const registration = await navigator.serviceWorker.getRegistration();
  return (await registration?.pushManager.getSubscription()) ?? null;
}

/** Whether a subscription was made with this computer's key. */
export function sameKey(current: ArrayBuffer | null | undefined, wanted: Uint8Array): boolean {
  if (!current) return false;
  const bytes = new Uint8Array(current);
  return bytes.length === wanted.length && bytes.every((b, i) => b === wanted[i]);
}

async function subscribe(key: string): Promise<PushSubscription> {
  const registration = await navigator.serviceWorker.ready;
  const wanted = fromB64url(key);
  const current = await registration.pushManager.getSubscription();
  if (current && sameKey(current.options.applicationServerKey, wanted)) return current;
  await current?.unsubscribe();
  return registration.pushManager.subscribe({ userVisibleOnly: true, applicationServerKey: wanted.slice().buffer });
}

async function keepText() {
  const cache = await caches.open(TEXT_CACHE);
  await cache.put(TEXT_PATH, new Response(t('push.body')));
}

async function tell(endpoint: string | null) {
  await transport?.request({ type: 'SetPushSubscription', endpoint });
}

/** Run on every connection: learns the computer's key and repeats the subscription. */
export async function syncPush(to: Transport): Promise<void> {
  transport = to;
  if (!supported()) return;
  const response = await to.request({ type: 'GetPushKey' });
  if (response.type !== 'PushKey') return;
  const key = response.public_key;
  publicKey = key;
  if (Notification.permission !== 'granted' || !(await subscription())) return;
  const kept = await subscribe(key);
  await keepText();
  await tell(kept.endpoint);
}

export async function pushState(): Promise<PushState> {
  if (!supported()) return ios() && !standalone() ? 'install' : 'unsupported';
  if (Notification.permission === 'denied') return 'denied';
  return Notification.permission === 'granted' && (await subscription()) ? 'on' : 'off';
}

/** From a tap only: the permission is asked first, before anything that would lose the tap. */
export async function enablePush(): Promise<PushState> {
  if ((await Notification.requestPermission()) !== 'granted') return pushState();
  if (!publicKey) throw new Error(t('push.failed'));
  const made = await subscribe(publicKey);
  await keepText();
  await tell(made.endpoint);
  return 'on';
}

export async function disablePush(): Promise<PushState> {
  await (await subscription())?.unsubscribe();
  await tell(null);
  return pushState();
}
