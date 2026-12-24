// The core speaks English and is not localized. Its messages that reach the screen are
// matched here and shown in the language of the interface; the technical detail they carry
// (a provider's own words, an HTTP status) is kept as it came. Unknown text is shown as is.
import { t, type Key } from './index';

/** The messages of ProviderError in henia-provider and the few the core adds to them. */
const KNOWN: { re: RegExp; key: Key }[] = [
  { re: /^The provider rejected the API key \(401\)\. Check the key in provider settings\.$/, key: 'core.auth' },
  { re: /^The provider account has no balance left \(402\)\. Top up the account and try again\.$/, key: 'core.noBalance' },
  { re: /^The provider rejected the request \(400\): (?<detail>[\s\S]*)$/, key: 'core.badRequest' },
  { re: /^Rate limit reached \(429\), retries did not help: (?<detail>[\s\S]*)$/, key: 'core.rateLimited' },
  { re: /^The provider returned HTTP (?<status>\d+): (?<detail>[\s\S]*)$/, key: 'core.http' },
  { re: /^The provider reported an error: (?<detail>[\s\S]*)$/, key: 'core.api' },
  { re: /^Could not reach the provider: (?<detail>[\s\S]*)$/, key: 'core.network' },
  { re: /^No connection to the provider: (?<detail>[\s\S]*)$/, key: 'core.unreachable' },
  { re: /^The response stream was cut off before the model finished\.$/, key: 'core.streamCut' },
  { re: /^The isolation of commands is on but could not be applied, so nothing was started\. (?<detail>[\s\S]*)$/, key: 'core.isolationFailed' },
  { re: /^The isolation of commands is on, and on Windows Henia cannot limit the commands of (?<detail>.+), so it was not started\./, key: 'core.isolationRefused' },
  { re: /^The provider sent an image that is not base64: (?<detail>[\s\S]*)$/, key: 'core.notBase64' },
];

/** A message of the core in the language of the interface. */
export function coreText(message: string): string {
  for (const { re, key } of KNOWN) {
    const m = re.exec(message);
    if (m) return t(key, { detail: m.groups?.detail ?? '', status: m.groups?.status ?? '' });
  }
  return message;
}
