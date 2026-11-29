# Remote access through app.henia.site

Status: deployed at app.henia.site. Phone layout and session attachment upload are being
updated on main; verify the production build, not only the development server.

Henia already lets a phone on the same Wi-Fi look at sessions, send messages and answer
permission requests (`crates/henia-core/src/network.rs`). Remote access gives the same
phone the same rights from anywhere, through `https://app.henia.site`.

Agents in Henia run commands on the computer. Whoever controls a paired phone can start
turns and allow single commands, so every choice below starts from security.

## Goals and limits

- The computer makes only an outbound WebSocket connection. No inbound ports, no port
  forwarding, no UPnP.
- End-to-end encryption between the computer and each phone. The relay routes opaque
  frames and cannot read or forge them.
- Pairing by QR code shown on the computer. Several phones. Each one revocable from the
  computer, and the relay forgets it.
- Phone rights equal LAN rights: view sessions, send messages, answer a permission once
  (allow once or deny), stop a turn, upload an attachment into an existing session.
  A phone attachment is limited to 10 MB to fit the encrypted message limit.
- Off by default. Turned on explicitly in Settings, Remote access. Turning it off closes
  the relay connection and every phone at once.
- The relay keeps routing data only. No message content, no logs of requests.

Not goals: sharing a computer between people, access from a desktop browser as a full
client, arbitrary filesystem access, a native phone app.

## Overview

```
 phone (PWA, app.henia.site)                 Cloudflare                     computer (henia-core)
 ---------------------------                 ----------                     ---------------------
 WebCrypto keys in IndexedDB     wss  ->  Worker  ->  Durable Object  <-  wss   remote.rs (outbound)
 Noise session per connection  ===== end-to-end encrypted frames =====  Noise session per phone
 same JSON protocol as the LAN                one DO per computer            server::connection +
 (ClientMessage / ServerMessage)              routes frames by channel       network_may gate
```

One Worker, `infra/remote-relay`, serves both:

- the PWA as static assets at `https://app.henia.site/`;
- the relay at `wss://app.henia.site/v1/...`, backed by one Durable Object per computer.

## Relay: Cloudflare Worker with Durable Objects

Why a Durable Object per computer: a WebSocket from the computer and the WebSockets from
its phones must meet in one place. A Durable Object addressed by
`idFromName(computer_id)` is exactly that, with strong consistency for its tiny state and
no database to run. KV is eventually consistent and cannot hold sockets; a plain Worker
cannot pair two sockets that arrive at different machines. Alternatives considered:

- A self-hosted relay (Go or Rust on a VPS): more to run and patch, and one more server
  holding everyone's routing. Rejected for now; the protocol does not depend on
  Cloudflare, so anyone can run their own relay later (`HENIA_RELAY_URL`).
- Cloudflare Tunnel per user: needs a Cloudflare account per user and exposes an HTTP
  origin instead of an end-to-end channel. Rejected.
- WebRTC peer to peer with the relay as signalling: fewer bytes through Cloudflare, but
  NAT traversal fails often on mobile networks and needs TURN anyway. Possible later as an
  optimisation; the encryption below works the same over it.

The Durable Object uses the WebSocket Hibernation API, so an idle computer connection
costs nothing while it waits. Keep-alive pings are answered with
`setWebSocketAutoResponse`, which does not wake the object.

### Endpoints

| Path | Who | Auth |
|---|---|---|
| `GET /v1/host/<computer_id>` (upgrade) | the computer | `Authorization: Bearer <computer_secret>` |
| `GET /v1/connect/<computer_id>` (upgrade) | a phone | first frame: `{device_id, relay_token}` or `{pair: ticket_tag}` |
| `GET /` and assets | the PWA | none, static |

Browsers cannot set headers on a WebSocket, so phones authenticate in the first frame,
never in the URL. Nothing secret appears in a URL anywhere.

### What the Durable Object stores

```
computer_secret_sha256      set on first connect (trust on first use), then compared
devices: { device_id -> relay_token_sha256 }      pushed by the computer
ticket: { tag, expires_at, tries }                only while a pairing is open
```

That is all. The computer re-sends its full device list on every connect, so anything
the relay holds that the computer no longer knows is dropped. Revoking a device on the
computer sends `revoke {device_id}`: the object deletes the entry and closes that phone's
socket.

`computer_id` is 128 random bits and `computer_secret` 256 random bits, both made on the
computer when remote access is first turned on and kept in its store (the secret in the
OS keychain, like provider keys). Turning on remote access again after "Forget this
computer" makes a new pair.

### Routing

Between the computer and its object, frames are JSON text:

```
relay -> computer   {t:"open",  ch, device_id | pairing:true}
both ways           {t:"data",  ch, d:<base64 ciphertext>}
both ways           {t:"close", ch}
computer -> relay   {t:"devices", list:[{device_id, token_sha256}]}
computer -> relay   {t:"pairing", tag, expires_at} | {t:"pairing_closed"}
computer -> relay   {t:"revoke", device_id}
```

Between a phone and the object, after the first frame, every WebSocket message is one
binary ciphertext frame. The object only copies bytes between the phone socket and its
channel on the computer socket, in order.

### Limits on the relay

- Per IP, through the Workers rate limiting binding: 60 connection attempts a minute to
  `/v1/connect`, 10 to `/v1/host`. Phones are counted per IP because they name their device
  only after the upgrade; the limit is generous for carriers that share one address.
- Phones back off on their own while the computer is offline (the relay closes with
  4404): 5 s, 10 s, 20 s and so on up to a minute, with jitter, and try again at once
  when the app comes back on screen or the network returns.
- Per computer: at most 8 phone channels at once, at most one open pairing ticket,
  5 wrong pairing attempts and the ticket is dropped.
- Per frame: 128 KiB of ciphertext. Larger application messages are split before
  encryption (see Framing).
- Per channel: 200 frames a second, then the channel is closed.
- A phone frame before authentication, or a wrong token: close with 4401 and count a
  failure for that IP.

## End-to-end encryption

### Primitives

- X25519 for key agreement, SHA-256 for hashing, AES-256-GCM as the AEAD.
- On the phone all of it is WebCrypto (`crypto.subtle`, X25519 is in Chrome and Edge 133+,
  Safari 17+, Firefox 130+). No crypto library is shipped in the PWA.
- XChaCha20-Poly1305 is not in WebCrypto, so it would need JS crypto code; AES-GCM is
  used instead. Nonces never repeat because every connection gets fresh keys and the
  nonce is a counter (below).
- On the computer: the `snow` crate (Noise) with its default resolver (`x25519-dalek`,
  `aes-gcm`, `sha2`).

### Protocol: Noise

Instead of a home-made handshake, the channel is the Noise Protocol Framework, the same
family WireGuard and WhatsApp use:

- every connection after pairing: `Noise_IK_25519_AESGCM_SHA256`;
- pairing: `Noise_IKpsk2_25519_AESGCM_SHA256`, with the one-time pairing secret as PSK.

The phone is the initiator. It knows the computer's static public key from the QR code
(so it can never be talked into a different computer), and sends its own static key
encrypted in the first message. The computer accepts a session only if that static key
belongs to a paired device. Both sides mix fresh ephemeral keys into every session:
forward secrecy, and a recorded session cannot be replayed into a new one.

The JS side is a small Noise implementation (handshake state, symmetric state, cipher
state, only the IK and IKpsk2 patterns) over WebCrypto. A fixture of handshake and
transport bytes produced by `snow` with fixed keys is checked byte for byte by the JS
tests, so both sides cannot drift apart.

### Transport and replay

- Each direction has its own key and a 64-bit counter nonce (Noise AESGCM nonce format).
  The counter only goes up; a frame that is replayed, dropped or reordered fails to
  decrypt and the channel is closed. The phone reconnects and does a new handshake.
- A session lasts at most 24 hours, then the computer closes it and the phone
  re-handshakes with new keys. Counters never reset under the same key.

### Framing

Noise messages are at most 65535 bytes. The plaintext is the existing JSON protocol
(`ClientMessage` / `ServerMessage`, one JSON value per message, exactly what the local and
LAN WebSockets carry). A JSON message longer than 65000 bytes is split: each Noise payload
starts with one byte, `0` for "more follows" and `1` for "last part". A reassembled
message over 16 MiB closes the channel.

### Keys at rest

- Computer: the static X25519 private key and `computer_secret` in the OS keychain
  (`keyring`, as for provider keys). Paired phones are stored as
  `{id, name, public_key, relay_token_sha256, paired_at, last_seen}`.
- Phone: the device static key is generated by WebCrypto as non-extractable and kept in
  IndexedDB as a `CryptoKey`. Page scripts can use it but cannot read its bytes. The
  computer's public key, `computer_id`, `device_id` and `relay_token` sit next to it.

## Pairing

1. On the computer, Settings, Remote access, "Pair a phone". The core makes a pairing
   secret (256 random bits) valid once for 5 minutes, sends the relay
   `{t:"pairing", tag: SHA-256("henia-pair-tag" || secret)}`, and shows a QR code of

   `https://app.henia.site/#pair=1.<computer_id>.<computer_public_key>.<secret>`

   (base64url parts). The part after `#` is never sent to any server, so the relay and
   Cloudflare never see the secret or the key. The same link can be copied for a phone
   that cannot scan.
2. The phone opens the link (the camera app, or the link pasted into the app). The PWA immediately
   removes the fragment from the address bar and history, generates its device key, and
   connects to `/v1/connect/<computer_id>` with `{pair: tag}`.
3. The object checks the tag against the open ticket and opens a pairing channel to the
   computer. A wrong tag counts toward the 5 tries.
4. Over that channel the phone runs `Noise_IKpsk2` with the secret as PSK. Its first
   message carries the device name (default from the browser, editable). Only someone who
   saw the QR code can produce a valid message; the computer counts a failure otherwise.
5. The computer stores the device, makes `device_id` and a 256-bit `relay_token`, sends
   them back inside the encrypted channel, sends the relay the new device list and
   `pairing_closed`, and shows "iPhone paired" in the settings page.
6. From now on the phone connects with `{device_id, relay_token}` and `Noise_IK`.

A 6-digit code is not offered for remote pairing: guessing it is cheap from the internet,
and it cannot carry the computer's key. The QR (or copied link) is the only way in.

## What a phone may do

The relay path ends in the same `server::connection` as the LAN path, with the same gate,
`network_may`: list and open sessions, read usage, send a message, send now, cancel a
queued message, stop a turn, continue now, cancel a wait, and answer a permission with
"allow once" or "deny". "Always allow", edited commands, settings, keys, rules, providers,
telemetry, pairing and device management stay on the computer. Every command added to
the protocol later is refused by default (`_ => false`).

Revoking a device, turning remote access off, or quitting Henia closes its sessions at
once. The settings page shows which phones are connected right now.

## How it fits with the LAN mode

- Same message protocol, same rights, same `network_may`. LAN and remote are separate
  switches and separate device lists (a LAN device holds a token hash, a remote device a
  public key), shown in one "Remote access" page in two groups.
- `server::connection` is changed to work over any pair of "text in / text out" streams
  instead of only an axum `WebSocket`, so the LAN socket and a decrypted relay channel run
  the identical code: gate, event forwarding, device stop.
- `Rights::Network { device_id }` gains a sibling `Rights::Remote { device_id }`; both use
  `network_may`, each checks its own device list.

## The web client (PWA)

- The same React app as the desktop UI, built in a separate Vite mode (`remote`) with a
  `RelayTransport` that implements the existing `Transport` interface on top of the Noise
  channel. The desktop UI already has a phone-width layout (the LAN mode serves it to
  phones), so screens, tokens, both themes and components are the same code.
- In remote mode the app hides what the phone may not do (settings, rules, "always
  allow"); the core refuses it anyway.
- A web manifest (name, the app icons, `display: standalone`) and a service worker that
  keeps the app shell, so it installs to the home screen and opens offline to a
  "computer is offline" state. Built with `npm run build:remote` in `apps/desktop/ui`
  (files in `apps/desktop/ui/remote-public`) into `infra/remote-relay/public`.
- First screen without a pairing: how to pair, and a field for the pairing link. In
  Safari on iPhone it first says to add Henia to the Home Screen and pair inside it, since
  the installed app may keep its own storage apart from Safari.
- Served by the relay Worker's static assets with a strict CSP:
  `default-src 'self'; connect-src 'self'; img-src 'self' data: blob:; script-src 'self';
  frame-ancestors 'none'`, no third-party scripts, no analytics.

## Threats and defences

| Threat | Defence | What is left |
|---|---|---|
| Relay or Cloudflare account compromised (reads traffic) | Noise end to end; relay has no keys | Metadata: which computer, how many phones, when, how much, IP addresses at the edge |
| Relay injects or alters frames | AEAD; any bad frame closes the channel | Denial of service |
| Relay pretends to be the computer | Computer key pinned from the QR; IK fails without its private key | None |
| Relay pretends to be a phone | Device key needed for IK; unknown keys refused by the computer | None |
| **Compromised Worker serves malicious PWA code** | Non-extractable device key (cannot be copied out); strict CSP with no third-party code; the build is reproducible from the repo, so its files can be compared with what app.henia.site serves | **Malicious code running in the page can still use the key while the page is open and act as the phone.** End to end protects against a relay that only reads, not against one that also rewrites the app. Users who need more can serve the PWA themselves or use LAN mode. |
| Stolen or lost phone | PWA lock (WebAuthn user verification or PIN, again after 15 minutes and before "allow once"); revoke from the computer (relay forgets it, sessions close); phone rights exclude settings and "always allow" | Someone who can pass the phone's own Face ID or PIN has phone rights until revoked |
| Replay | Fresh ephemerals per session, counter nonces, strict order | None |
| Brute-forcing pairing | 256-bit secret only in the QR fragment; ticket valid once, 5 minutes, 5 tries; relay checks a tag first; rate limits per IP | None practical |
| Stealing `computer_id` to impersonate the computer to the relay | `computer_secret` checked by the object (TOFU) | Someone who registers a random id first gains nothing: ids are random and unguessable |
| Flooding a computer | Per-IP and per-computer limits on the relay; computer drops channels that fail the handshake | Bandwidth on Cloudflare |
| Turned on by mistake | Off by default; explicit switch; settings page shows connected phones | None |

## Telemetry and privacy

The relay keeps, per computer: a hash of its secret, the ids of its phones with hashes of
their relay tokens, and while a pairing is open a hash of the pairing tag. Nothing about
sessions, messages, files, commands or models ever reaches it in readable form. Worker
invocation logs are off (as in `infra/update-worker`), and nothing is written per
request. Turning remote access off and choosing "Forget this computer" deletes the
object's storage.

No product telemetry is added for remote access, beyond the existing opt-in setting
`remote_access` already reported by the core.

Proposed text for `/privacy` (the page lives in `infra/update-worker`, owned by the server
work; this text is handed over, not edited there):

> **Remote access (app.henia.site).** If you turn on remote access, Henia on your
> computer keeps a connection to our relay at app.henia.site so your phone can reach it.
> Everything between your computer and your phone is end-to-end encrypted; the relay
> cannot read it. The relay stores only what it needs to route: a random id for your
> computer, a hash of its secret, and random ids of your paired phones with hashes of
> their tokens. It does not store messages, sessions, IP addresses or request logs.
> Cloudflare, which runs the relay, sees IP addresses and traffic volume as part of
> carrying the connection. Revoking a phone deletes it from the relay; turning remote
> access off and forgetting the computer deletes everything about it.

## Implementation plan (stage 2)

- `infra/remote-relay`: Worker + Durable Object (SQLite storage class), static assets for
  the PWA, rate limiting binding; tests with `@cloudflare/vitest-pool-workers` like
  `infra/update-worker`.
- `crates/henia-core/src/remote.rs`: settings, keys, devices, pairing, the outbound
  connection with reconnect and backoff, Noise per channel via `snow`, channels into
  `server::connection`. `HENIA_RELAY_URL` overrides the relay for tests.
- `henia-protocol`: `RemoteSettings`, `RemotePairing`, `RemoteDevice`, commands
  `GetRemote`, `SetRemote`, `StartRemotePairing`, `RevokeRemoteDevice`, `ForgetRemote`
  (all refused by `network_may`).
- UI: a "Remote access through app.henia.site" group in the existing Remote page with the
  switch, QR, link, devices, revoke; `RelayTransport`, Noise over WebCrypto, Vite mode
  `remote`, manifest and service worker.
- End-to-end test: `henia-core serve` with the fake provider, the relay under
  `wrangler dev`, and a Node client using the PWA's own crypto and transport: pair, send
  a message, receive the answer, revoke, get refused.

## Deploying

1. Cloudflare: the account that `wrangler login` uses must hold the zone `henia.site`.
2. `npm ci` in `apps/desktop/ui` and in `infra/remote-relay`.
3. `npm run deploy` in `infra/remote-relay`: it builds the phone app
   (`apps/desktop/ui`, `npm run build:remote`) into `public/` and runs `wrangler deploy`.
   The rate limit `namespace_id` values (4701, 4702) must be unused in the account. `wrangler.jsonc` declares the custom domain
   `app.henia.site`, the Durable Object class with its migration, the assets folder and
   the rate limiting binding, so no dashboard setup beyond the zone is needed. No
   secrets are required by the relay.
4. Durable Objects with SQLite storage are available on the Workers Free plan; on the
   Paid plan the limits are higher.

## Phone lock

The PWA is locked by default, so a phone left unlocked on a table is not enough.

- With a platform authenticator (Face ID, fingerprint, the phone's own PIN): a WebAuthn
  credential made at pairing with `authenticatorAttachment: "platform"` and
  `userVerification: "required"`. Unlocking is a `navigator.credentials.get` for that
  credential; the PWA checks the UV flag in the authenticator data.
- Without one: a local PIN of at least 6 digits, kept only as PBKDF2-SHA256 (310 000
  rounds, random salt) in IndexedDB. After 10 wrong PINs the PWA forgets the pairing and
  the phone must be paired again.
- The lock comes back after 15 minutes without a touch, and is asked again before
  "Allow once" on a permission request.

This is a local gate against someone holding the phone, not a cryptographic one: the
device key cannot be wrapped by the lock without making it extractable. It does not help
against malicious PWA code (see Threats).

## Notifications on the computer

A phone connecting after at least 10 minutes away raises a quiet system notification
"Device <name> connected" (desktop app, when notifications are allowed); quick
reconnects of a mobile connection stay silent. The Remote access page shows which phones
are online now. A switch in the same page turns the notifications off
(`RemoteSettings.notify_connect`, on by default).

## Your own relay

Henia is open source, and the relay is part of it. To run your own:

1. Use your own Cloudflare account and a domain on it.
2. In `infra/remote-relay/wrangler.jsonc` change the `routes` pattern to your host, then
   `npm ci && npm run build && npx wrangler deploy` in that folder.
3. In Henia, Settings, Remote access, Advanced, set "Relay address" to
   `https://your.host`. Pairing links and QR codes then point to your host, and the PWA
   is served from there.

Changing the relay address drops the connection and the paired phones: they belong to
the old relay. Everything else (keys, protocol, rights) is the same.

## Saved access across Safari and the installed app

The device identity and pairing are committed together in IndexedDB. A temporary unknown-device response does not erase them. Explicit revocation removes local access; the relay also remembers a bounded list of revoked IDs so an offline phone receives the same result later.

Safari and an installed iOS app have separate IndexedDB stores. On authenticators supporting WebAuthn PRF, Save access creates a discoverable passkey and stores an AES-GCM encrypted recovery capsule on the relay. Restore saved access asks for that passkey and restores the same paired device without a new QR code. Older authenticators can still pair directly inside the installed app.

The PRF output derives separate encryption and secondary X25519 identity keys using domain-separated SHA-256 inputs. The original non-extractable private key is never exported. The recovery private key is imported as non-extractable. The desktop accepts its public key only from the already authenticated remote device itself (or its local administrator). Revocation removes both identities. The relay holds only ciphertext and a writer-token hash under an opaque credential hash, with size and rate limits. Recovery is specific to the app origin and passkey availability.

## Phone access to office workspaces

The phone can select already configured workspaces and open their existing managed conversations. Each paired connection gets private internal Office channel IDs. Nested commands retain the original phone session allowlist; settings, keys, importing unmanaged CLI history and always-allow permissions stay unavailable. Closing the phone closes only its own forwarding sockets. Office work continues while its runtime and container remain running. Biometric or PIN confirmation is requested by the phone's root gate, including actions originating in an embedded workspace.

## Open questions

- Whether remote phones should ever get "always allow". The design says no.
