// The remote access relay of Henia, served at app.henia.site (see docs/remote.md).
//
// The Worker serves the phone app (static assets) and routes WebSockets under /v1/ to one
// Durable Object per computer. The computer and its phones meet there. Everything between
// them is end to end encrypted (Noise): this code only copies opaque frames and keeps the
// routing data below. It never sees keys, messages or commands.
import { DurableObject } from "cloudflare:workers";

// Close codes a phone or the computer can act on.
export const CLOSE = {
  unauthorized: 4401,
  revoked: 4403,
  offline: 4404,
  timeout: 4408,
  replaced: 4409,
  tooBig: 4413,
  tooMany: 4429,
  bad: 4400,
};

// Limits. A frame is one Noise message (at most 64 KiB) plus room.
export const LIMITS = {
  frameBytes: 128 * 1024,
  hostFrameChars: 200 * 1024,
  phones: 8,
  waiting: 8,
  pairingTries: 5,
  framesPerSecond: 200,
  devices: 64,
  tombstones: 1024,
  authMs: 10_000,
};

const ID = /^[A-Za-z0-9_-]{22}$/;
const B64URL = /^[A-Za-z0-9_-]{20,100}$/;

export default {
  async fetch(request, env) {
    const url = new URL(request.url);
    const recovery = url.pathname.match(/^\/v1\/recovery\/([0-9a-f]{64})$/);
    if (recovery) {
      const limiter = request.method === 'GET' ? env.CONNECT_LIMIT : env.HOST_LIMIT;
      if (limiter && !(await limiter.limit({key:request.headers.get('cf-connecting-ip')??'local'})).success) return new Response('Try again later',{status:429});
      return env.HOSTS.get(env.HOSTS.idFromName('recovery:'+recovery[1])).fetch(request);
    }
    const match = url.pathname.match(/^\/v1\/(host|connect)\/([^/]+)$/);
    if (!url.pathname.startsWith("/v1/")) return env.ASSETS.fetch(request);
    if (!match || !ID.test(match[2])) return new Response("Not found", { status: 404 });
    if (request.headers.get("upgrade")?.toLowerCase() !== "websocket") {
      return new Response("Expected a WebSocket", { status: 426 });
    }
    const limiter = match[1] === "host" ? env.HOST_LIMIT : env.CONNECT_LIMIT;
    if (limiter) {
      const ip = request.headers.get("cf-connecting-ip") ?? "local";
      const { success } = await limiter.limit({ key: ip });
      if (!success) return new Response("Too many connections, try again in a minute", { status: 429 });
    }
    const stub = env.HOSTS.get(env.HOSTS.idFromName(match[2]));
    return stub.fetch(request);
  },
};

export async function sha256(text) {
  const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text));
  return [...new Uint8Array(digest)].map((b) => b.toString(16).padStart(2, "0")).join("");
}

// Compares in time that does not depend on where the strings differ.
export function same(a, b) {
  if (typeof a !== "string" || typeof b !== "string" || a.length !== b.length) return false;
  let diff = 0;
  for (let i = 0; i < a.length; i++) diff |= a.charCodeAt(i) ^ b.charCodeAt(i);
  return diff === 0;
}

export function toBase64(bytes) {
  let text = "";
  for (let i = 0; i < bytes.length; i += 0x8000) text += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return btoa(text);
}

export function fromBase64(text) {
  const raw = atob(text);
  const bytes = new Uint8Array(raw.length);
  for (let i = 0; i < raw.length; i++) bytes[i] = raw.charCodeAt(i);
  return bytes;
}

function randomId() {
  const bytes = crypto.getRandomValues(new Uint8Array(12));
  return toBase64(bytes).replace(/\+/g, "-").replace(/\//g, "_");
}

// Keep only device ids, ordered by their latest revocation. No tokens or keys.
function rememberRevoked(previous, ids) {
  const revoked = new Set(previous);
  for (const id of ids) {
    revoked.delete(id);
    revoked.add(id);
  }
  return [...revoked].slice(-LIMITS.tombstones);
}

// One computer and its phones. Storage holds only: the hash of the computer's secret, its
// paired devices as {device_id: sha256(relay_token)}, bounded revoked ids, and an open pairing ticket.
export class Host extends DurableObject {
  constructor(ctx, env) {
    super(ctx, env);
    this.env = env;
    // Keep-alive pings are answered without waking the object.
    ctx.setWebSocketAutoResponse(new WebSocketRequestResponsePair("ping", "pong"));
  }

  now() {
    return this.env.NOW ? this.env.NOW() : Date.now();
  }

  host() {
    return this.ctx.getWebSockets("host")[0] ?? null;
  }

  phones() {
    return this.ctx.getWebSockets("phone");
  }

  phone(ch) {
    return this.phones().find((ws) => ws.deserializeAttachment()?.ch === ch) ?? null;
  }

  async fetch(request) {
    if (new URL(request.url).pathname.startsWith('/v1/recovery/')) return this.recovery(request);
    const role = new URL(request.url).pathname.split("/")[2];
    const pair = new WebSocketPair();
    const [client, server] = Object.values(pair);
    if (role === "host") {
      const auth = request.headers.get("authorization") ?? "";
      const secret = auth.startsWith("Bearer ") ? auth.slice(7) : "";
      if (!B64URL.test(secret) || secret.length < 43) return new Response("Unauthorized", { status: 401 });
      const hash = await sha256(secret);
      const known = await this.ctx.storage.get("secret");
      if (known && !same(known, hash)) return new Response("Unauthorized", { status: 401 });
      if (!known) await this.ctx.storage.put("secret", hash);
      // A new connection of the computer replaces the old one.
      for (const old of this.ctx.getWebSockets("host")) old.close(CLOSE.replaced, "Replaced by a new connection");
      this.ctx.acceptWebSocket(server, ["host"]);
      server.serializeAttachment({ role: "host" });
    } else {
      if (this.phones().length >= LIMITS.phones + LIMITS.waiting) {
        return new Response("Too many connections", { status: 429 });
      }
      this.ctx.acceptWebSocket(server, ["phone"]);
      server.serializeAttachment({ role: "phone", state: "auth", ch: randomId(), since: this.now() });
      const alarm = await this.ctx.storage.getAlarm();
      if (alarm === null) await this.ctx.storage.setAlarm(this.now() + LIMITS.authMs);
    }
    return new Response(null, { status: 101, webSocket: client });
  }

  // Only an opaque, passkey-encrypted connection capsule. No device private key is stored here.
  async recovery(request) {
    const headers = {'Content-Type':'application/json','Cache-Control':'no-store'};
    if (request.method === 'GET') {
      const value = await this.ctx.storage.get('capsule');
      return new Response(value??'{}',{status:value?200:404,headers});
    }
    const token = request.headers.get('authorization')?.match(/^Bearer ([A-Za-z0-9_-]{43})$/)?.[1];
    if (!token) return new Response('{}',{status:403,headers});
    if (!['PUT','DELETE'].includes(request.method)) return new Response('{}',{status:405,headers});
    const owner = await sha256(token);
    let text = '';
    if (request.method === 'PUT') {
      const reader = request.body?.getReader();
      if (!reader) return new Response('{}',{status:400,headers});
      const pieces=[];let size=0;
      for (;;) {
        const {done,value}=await reader.read();if(done)break;
        size+=value.byteLength;if(size>8192){await reader.cancel();return new Response('{}',{status:413,headers});}
        pieces.push(value);
      }
      const bytes=new Uint8Array(size);let at=0;for(const piece of pieces){bytes.set(piece,at);at+=piece.length;}
      text=new TextDecoder().decode(bytes);
      let value;try{value=JSON.parse(text);}catch{return new Response('{}',{status:400,headers});}
      if(!value||value.v!==1||typeof value.iv!=='string'||!/^[A-Za-z0-9_-]{16}$/.test(value.iv)||typeof value.data!=='string'||!value.data.length||value.data.length>6000||!/^[A-Za-z0-9_-]+$/.test(value.data))return new Response('{}',{status:400,headers});
      text=JSON.stringify({v:1,iv:value.iv,data:value.data});
    }
    const status=await this.ctx.storage.transaction(async(storage)=>{
      const known=await storage.get('owner');
      if(known&&!same(known,owner))return 403;
      if(request.method==='DELETE'){if(!known)return 404;await storage.delete(['owner','capsule']);return 204;}
      await storage.put({owner,capsule:text});return 204;
    });
    return new Response(null,{status,headers});
  }

  // Phones that did not say who they are in time are dropped.
  async alarm() {
    let waiting = false;
    for (const ws of this.phones()) {
      const a = ws.deserializeAttachment();
      if (a?.state !== "auth") continue;
      if (this.now() - a.since >= LIMITS.authMs) ws.close(CLOSE.timeout, "No authentication");
      else waiting = true;
    }
    if (waiting) await this.ctx.storage.setAlarm(this.now() + LIMITS.authMs);
  }

  async webSocketMessage(ws, message) {
    const a = ws.deserializeAttachment();
    if (a?.role === "host") return this.fromHost(ws, message);
    if (a?.role === "phone") return this.fromPhone(ws, a, message);
  }

  async webSocketClose(ws, code) {
    const a = ws.deserializeAttachment();
    if (a?.role === "host") {
      // Only when this was the current computer connection, not one it replaced.
      if (code !== CLOSE.replaced && !this.ctx.getWebSockets("host").some((h) => h !== ws)) {
        for (const phone of this.phones()) phone.close(CLOSE.offline, "The computer went offline");
      }
    } else if (a?.role === "phone" && a.state === "open") {
      this.sendHost({ t: "close", ch: a.ch });
    }
  }

  async webSocketError(ws) {
    await this.webSocketClose(ws, 1006);
  }

  sendHost(message) {
    const host = this.host();
    if (!host) return false;
    try {
      host.send(JSON.stringify(message));
      return true;
    } catch {
      return false;
    }
  }

  async fromHost(ws, message) {
    if (typeof message !== "string") return;
    if (message.length > LIMITS.hostFrameChars) return ws.close(CLOSE.tooBig, "Frame too big");
    let m;
    try {
      m = JSON.parse(message);
    } catch {
      return;
    }
    switch (m?.t) {
      case "data": {
        const phone = this.phone(m.ch);
        if (!phone || typeof m.d !== "string") return;
        let bytes;
        try {
          bytes = fromBase64(m.d);
        } catch {
          return;
        }
        if (bytes.length > LIMITS.frameBytes) return;
        phone.send(bytes);
        return;
      }
      case "close":
        this.phone(m.ch)?.close(1000, "Closed by the computer");
        return;
      case "devices": {
        if (!Array.isArray(m.list) || m.list.length > LIMITS.devices) return;
        const devices = {};
        for (const d of m.list) {
          if (typeof d?.device_id === "string" && ID.test(d.device_id) && /^[0-9a-f]{64}$/.test(d.token_sha256)) {
            devices[d.device_id] = d.token_sha256;
          }
        }
        await this.ctx.storage.transaction(async (storage) => {
          const stored = await storage.get(["devices", "revoked"]);
          const old = stored.get("devices") ?? {};
          const removed = Object.keys(old).filter((id) => !Object.hasOwn(devices, id));
          const revoked = rememberRevoked(stored.get("revoked") ?? [], removed);
          await storage.put({ devices, revoked });
        });
        // Phones of devices the computer no longer knows end now.
        for (const phone of this.phones()) {
          const pa = phone.deserializeAttachment();
          if (pa?.device_id && !devices[pa.device_id]) phone.close(CLOSE.revoked, "This device was removed");
        }
        return;
      }
      case "revoke": {
        if (typeof m.device_id !== "string" || !ID.test(m.device_id)) return;
        await this.ctx.storage.transaction(async (storage) => {
          const stored = await storage.get(["devices", "revoked"]);
          const devices = stored.get("devices") ?? {};
          delete devices[m.device_id];
          const revoked = rememberRevoked(stored.get("revoked") ?? [], [m.device_id]);
          await storage.put({ devices, revoked });
        });
        for (const phone of this.phones()) {
          if (phone.deserializeAttachment()?.device_id === m.device_id) phone.close(CLOSE.revoked, "This device was removed");
        }
        return;
      }
      case "pairing":
        if (typeof m.tag !== "string" || !B64URL.test(m.tag) || typeof m.expires_at !== "number") return;
        await this.ctx.storage.put("ticket", { tag: m.tag, expires_at: m.expires_at, tries: 0 });
        return;
      case "pairing_closed":
        await this.ctx.storage.delete("ticket");
        return;
      // Answered after everything the computer sent before it took effect.
      case "echo":
        ws.send(JSON.stringify({ t: "echo" }));
        return;
      case "forget":
        for (const phone of this.phones()) phone.close(CLOSE.revoked, "This computer turned remote access off");
        await this.ctx.storage.deleteAll();
        ws.close(1000, "Forgotten");
        return;
    }
  }

  async fromPhone(ws, a, message) {
    if (a.state === "auth") return this.authenticate(ws, a, message);
    if (typeof message === "string") return ws.close(CLOSE.bad, "Expected binary frames");
    if (message.byteLength > LIMITS.frameBytes) return ws.close(CLOSE.tooBig, "Frame too big");
    // A rough per second budget, kept with the socket so it survives hibernation.
    const second = Math.floor(this.now() / 1000);
    const count = a.second === second ? a.count + 1 : 1;
    if (count > LIMITS.framesPerSecond) return ws.close(CLOSE.tooMany, "Too many frames");
    ws.serializeAttachment({ ...a, second, count });
    if (!this.sendHost({ t: "data", ch: a.ch, d: toBase64(new Uint8Array(message)) })) {
      ws.close(CLOSE.offline, "The computer is offline");
    }
  }

  async authenticate(ws, a, message) {
    let m;
    try {
      m = typeof message === "string" ? JSON.parse(message) : null;
    } catch {
      m = null;
    }
    let open;
    if (m && typeof m.device_id === "string" && typeof m.token === "string") {
      // Hash first: reading storage last keeps a revoke from slipping in between the check
      // and opening the channel (nothing below awaits anything but storage).
      const hash = await sha256(m.token);
      const stored = await this.ctx.storage.get(["devices", "revoked"]);
      const known = (stored.get("devices") ?? {})[m.device_id];
      if (!known) {
        const revoked = (stored.get("revoked") ?? []).includes(m.device_id);
        return ws.close(revoked ? CLOSE.revoked : CLOSE.unauthorized, revoked ? "This device was removed" : "Unknown device");
      }
      if (!same(known, hash)) return ws.close(CLOSE.unauthorized, "Wrong token");
      open = { device_id: m.device_id };
    } else if (m && typeof m.pair === "string") {
      const ticket = await this.ctx.storage.get("ticket");
      if (!ticket || ticket.expires_at <= this.now()) {
        await this.ctx.storage.delete("ticket");
        return ws.close(CLOSE.unauthorized, "No pairing is open");
      }
      if (!same(ticket.tag, m.pair)) {
        ticket.tries += 1;
        if (ticket.tries >= LIMITS.pairingTries) await this.ctx.storage.delete("ticket");
        else await this.ctx.storage.put("ticket", ticket);
        return ws.close(CLOSE.unauthorized, "Wrong pairing code");
      }
      // A ticket lets one phone in.
      await this.ctx.storage.delete("ticket");
      open = { pairing: true };
    } else {
      return ws.close(CLOSE.unauthorized, "Expected authentication");
    }
    if (!this.host()) return ws.close(CLOSE.offline, "The computer is offline");
    const open_ = this.phones().filter((p) => p.deserializeAttachment()?.state === "open").length;
    if (open_ >= LIMITS.phones) return ws.close(CLOSE.tooMany, "Too many phones connected");
    ws.serializeAttachment({ role: "phone", state: "open", ch: a.ch, ...open });
    this.sendHost({ t: "open", ch: a.ch, ...open });
    ws.send(JSON.stringify({ t: "ready" }));
  }
}
