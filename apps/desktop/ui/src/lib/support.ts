// A message to support: the checks the core and the server make, shown before sending,
// the images, the name and email kept for next time, and a clear line for every answer.
import type { SupportOutcome } from '@protocol/SupportOutcome';
import type { SupportDiagnosticsPreview } from '@protocol/SupportDiagnosticsPreview';
import type { Key } from '../i18n';
import { SERVER_URL } from './server';

/** The versions of the documents the checkbox accepts, sent with each message. */
export const TERMS_VERSION = '2026-11-14';
export const PRIVACY_VERSION = '2026-11-14';
export const TERMS_URL = `${SERVER_URL}/terms`;
export const SUPPORT_PRIVACY_URL = `${SERVER_URL}/privacy`;

export const MAX_IMAGES = 5;
export const MAX_IMAGE_BYTES = 5 * 1024 * 1024;
export const IMAGE_TYPES = ['image/png', 'image/jpeg', 'image/webp'];
export const MAX_NAME = 100;
export const MAX_MESSAGE = 10_000;

export interface SupportForm {
  name: string;
  email: string;
  message: string;
  accepted: boolean;
}

export type Field = 'name' | 'email' | 'message' | 'terms';
export type FormErrors = Partial<Record<Field, Key>>;

// The server's own pattern: nothing in the local part that could start a header, and a
// domain of dot separated labels.
const EMAIL = /^[^\s@?&%,;:<>()[\]\\"']{1,64}@[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?(?:\.[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?)+$/;

/** The same check of an address as the core and the server. */
export function emailOk(email: string): boolean {
  return email.length <= 254 && EMAIL.test(email);
}

/** What keeps the form from going, field by field. Empty when it may be sent. */
export function checkForm(f: SupportForm): FormErrors {
  const errors: FormErrors = {};
  const name = f.name.trim().length;
  if (!name) errors.name = 'support.err.nameEmpty';
  else if (name > MAX_NAME) errors.name = 'support.err.nameLong';
  if (!f.email.trim()) errors.email = 'support.err.emailEmpty';
  else if (!emailOk(f.email.trim())) errors.email = 'support.err.emailBad';
  const message = f.message.trim().length;
  if (!message) errors.message = 'support.err.messageEmpty';
  else if (message > MAX_MESSAGE) errors.message = 'support.err.messageLong';
  if (!f.accepted) errors.terms = 'support.err.terms';
  return errors;
}

/** Why an image cannot be added, or null. `count`: images already there. */
export function imageProblem(file: { type: string; size: number }, count: number): Key | null {
  if (count >= MAX_IMAGES) return 'support.err.imageCount';
  if (!IMAGE_TYPES.includes(file.type)) return 'support.err.imageType';
  if (file.size > MAX_IMAGE_BYTES) return 'support.err.imageSize';
  return null;
}

/** An image the user added: its name and bytes, and a preview address while it is shown. */
export interface Attached {
  id: string;
  name: string;
  type: string;
  size: number;
  data: string;
  preview: string;
}

/** The bytes of a file as base64, for the command to the core. */
export function toBase64(bytes: Uint8Array): string {
  let text = '';
  for (let i = 0; i < bytes.length; i += 0x8000) text += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return btoa(text);
}

const KEPT = 'henia.support.contact';

/** The name and email of the last message, so the next one does not ask again. */
export function recallContact(): { name: string; email: string } {
  try {
    const v = JSON.parse(localStorage.getItem(KEPT) ?? '{}') as { name?: unknown; email?: unknown };
    return { name: typeof v.name === 'string' ? v.name : '', email: typeof v.email === 'string' ? v.email : '' };
  } catch {
    return { name: '', email: '' };
  }
}

export function keepContact(name: string, email: string) {
  try {
    localStorage.setItem(KEPT, JSON.stringify({ name: name.trim(), email: email.trim() }));
  } catch {
    // Without storage the form simply asks again next time.
  }
}

/** Sends the message; the core does the proof of work the server asks for first. */
export async function prepareSupportDiagnostics(spaceId: string | null): Promise<SupportDiagnosticsPreview> {
  const { transport } = await import('../transport');
  const { preview } = await transport.request({ type: 'PrepareSupportDiagnostics', space_id: spaceId });
  return preview;
}

export async function sendSupport(f: SupportForm, images: Attached[], diagnostics?: SupportDiagnosticsPreview | null): Promise<SupportOutcome> {
  if (diagnostics && (!/^[a-f0-9]{32}$/i.test(diagnostics.id) || diagnostics.expires_at <= Date.now())) {
    return { result: 'invalid', field: 'diagnostics', error: '' };
  }
  // Loaded here: the demo core uses the checks of this file, and the transport loads the demo core.
  const { transport } = await import('../transport');
  const { outcome } = await transport.request({
    type: 'SendSupport',
    request: {
      name: f.name.trim(),
      email: f.email.trim(),
      message: f.message,
      terms_version: TERMS_VERSION,
      privacy_version: PRIVACY_VERSION,
      images: images.map((i) => ({ name: i.name, data: i.data })),
      ...(diagnostics ? { diagnostics_id: diagnostics.id } : {}),
    },
  });
  if (outcome.result === 'sent') keepContact(f.name, f.email);
  return outcome;
}

/** The line the screen shows for an answer that is not a success. */
export function outcomeText(o: SupportOutcome): { key: Key; params?: Record<string, string | number> } {
  switch (o.result) {
    case 'sent':
      return { key: 'support.sent' };
    case 'invalid':
      if (o.field === 'diagnostics') return { key: 'support.diagnosticsExpired' };
      return o.field === 'email' ? { key: 'support.err.emailBad' } : o.field === 'name' ? { key: 'support.err.nameEmpty' } : o.field === 'message' ? { key: 'support.err.messageEmpty' } : o.field === 'image' ? { key: 'support.err.imageServer' } : { key: 'support.out.invalid', params: { error: o.error || o.field } };
    case 'too_large':
      return { key: 'support.out.tooLarge' };
    case 'too_many':
      return { key: 'support.out.tooMany' };
    case 'unreachable':
      return { key: 'support.out.unreachable' };
    case 'failed':
      return { key: 'support.out.failed', params: { status: o.status } };
  }
}

/** The form field an answer points at, to mark it. */
export function outcomeField(o: SupportOutcome): Field | 'image' | null {
  if (o.result !== 'invalid') return null;
  return (['name', 'email', 'message', 'image'] as const).find((f) => f === o.field) ?? null;
}
