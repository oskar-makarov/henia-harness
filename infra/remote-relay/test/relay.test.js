// The relay: who may connect, what it keeps, and that it only copies frames.
import { SELF, runDurableObjectAlarm, runInDurableObject } from "cloudflare:test";
import { env } from "cloudflare:workers";
import { describe, expect, it } from "vitest";
import { CLOSE, LIMITS, sha256 } from "../src/index.js";

const BASE = "https://app.henia.site";
let n = 0;
// A fresh computer id (22 base64url characters) for every test.
const newId = () => `computer${String(++n).padStart(14, "0")}`;
const SECRET = "s".repeat(43);
const TOKEN = "t".repeat(43);
const DEVICE = "device0000000000000001";

async function socket(path, headers = {}, ip = `198.51.100.${n}`) {
  const response = await SELF.fetch(BASE + path, { headers: { upgrade: "websocket", "cf-connecting-ip": ip, ...headers } });
  if (response.status !== 101) return { status: response.status };
  const ws = response.webSocket;
  ws.accept();
  const inbox = [];
  let wake = null;
  let closed = null;
  let onClose = null;
  ws.addEventListener("message", (e) => {
    inbox.push(e.data);
    wake?.();
  });
  ws.addEventListener("close", (e) => {
    closed = { code: e.code, reason: e.reason };
    onClose?.(closed);
    wake?.();
  });
  return {
    status: 101,
    ws,
    send: (m) => ws.send(typeof m === "string" || m instanceof Uint8Array ? m : JSON.stringify(m)),
    async next() {
      while (!inbox.length) {
        if (closed) throw new Error(`closed ${closed.code}`);
        await new Promise((r) => (wake = r));
      }
      const m = inbox.shift();
      if (typeof m === "string") return JSON.parse(m);
      return new Uint8Array(m instanceof Blob ? await m.arrayBuffer() : m);
    },
    closed: () => (closed ? Promise.resolve(closed) : new Promise((r) => (onClose = r))),
  };
}

// A round trip through the object, so what the computer sent took effect.
async function sync(h) {
  h.send({ t: "echo" });
  expect(await h.next()).toEqual({ t: "echo" });
}

const host = (id, secret = SECRET) => socket(`/v1/host/${id}`, { authorization: `Bearer ${secret}` });
const phone = (id) => socket(`/v1/connect/${id}`);

async function withDevice(id) {
  const h = await host(id);
  h.send({ t: "devices", list: [{ device_id: DEVICE, token_sha256: await sha256(TOKEN) }] });
  await sync(h);
  return h;
}

describe("the computer", () => {
  it("claims its id with the first secret and keeps others out", async () => {
    const id = newId();
    const first = await host(id);
    expect(first.status).toBe(101);
    expect((await host(id, "x".repeat(43))).status).toBe(401);
    expect((await host(id, "short")).status).toBe(401);
    const again = await host(id);
    expect(again.status).toBe(101);
    expect((await first.closed()).code).toBe(CLOSE.replaced);
  });

  it("stores only a hash of the secret, and forgets everything on request", async () => {
    const id = newId();
    const h = await withDevice(id);
    const stub = env.HOSTS.get(env.HOSTS.idFromName(id));
    await runInDurableObject(stub, async (_o, state) => {
      const all = Object.fromEntries(await state.storage.list());
      expect(all.secret).toBe(await sha256(SECRET));
      expect(JSON.stringify(all)).not.toContain(SECRET);
      expect(JSON.stringify(all)).not.toContain(TOKEN);
    });
    h.send({ t: "forget" });
    await h.closed();
    await runInDurableObject(stub, async (_o, state) => {
      expect((await state.storage.list()).size).toBe(0);
    });
  });

  it("refuses paths that are not a computer id and plain requests", async () => {
    expect((await SELF.fetch(`${BASE}/v1/host/short`)).status).toBe(404);
    expect((await SELF.fetch(`${BASE}/v1/host/${newId()}`)).status).toBe(426);
  });
});

describe("a paired phone", () => {
  it("gets through with its token, and frames are copied both ways untouched", async () => {
    const id = newId();
    const h = await withDevice(id);
    const p = await phone(id);
    p.send({ device_id: DEVICE, token: TOKEN });
    const open = await h.next();
    expect(open).toMatchObject({ t: "open", device_id: DEVICE });
    expect(await p.next()).toEqual({ t: "ready" });

    p.send(new Uint8Array([1, 2, 3, 250]));
    const data = await h.next();
    expect(data).toEqual({ t: "data", ch: open.ch, d: "AQID+g==" });
    h.send({ t: "data", ch: open.ch, d: "BAUG" });
    expect([...(await p.next())]).toEqual([4, 5, 6]);

    p.ws.close(1000);
    expect(await h.next()).toEqual({ t: "close", ch: open.ch });
  });

  it("is refused with a wrong token or an unknown device", async () => {
    const id = newId();
    await withDevice(id);
    const wrong = await phone(id);
    wrong.send({ device_id: DEVICE, token: "u".repeat(43) });
    expect((await wrong.closed()).code).toBe(CLOSE.unauthorized);
    const unknown = await phone(id);
    unknown.send({ device_id: "device0000000000000009", token: TOKEN });
    expect((await unknown.closed()).code).toBe(CLOSE.unauthorized);
    const nothing = await phone(id);
    nothing.send(new Uint8Array([1]));
    expect((await nothing.closed()).code).toBe(CLOSE.unauthorized);
  });

  it("is cut off and forgotten when revoked", async () => {
    const id = newId();
    const h = await withDevice(id);
    const p = await phone(id);
    p.send({ device_id: DEVICE, token: TOKEN });
    await h.next();
    h.send({ t: "revoke", device_id: DEVICE });
    expect((await p.closed()).code).toBe(CLOSE.revoked);
    const again = await phone(id);
    again.send({ device_id: DEVICE, token: TOKEN });
    expect((await again.closed()).code).toBe(CLOSE.revoked);
  });

  it("is cut off when the computer's new list leaves it out", async () => {
    const id = newId();
    const h = await withDevice(id);
    const p = await phone(id);
    p.send({ device_id: DEVICE, token: TOKEN });
    await h.next();
    h.send({ t: "devices", list: [] });
    expect((await p.closed()).code).toBe(CLOSE.revoked);
    const again = await phone(id);
    again.send({ device_id: DEVICE, token: TOKEN });
    expect((await again.closed()).code).toBe(CLOSE.revoked);

  });

  it("hears that the computer is offline", async () => {
    const id = newId();
    const h = await withDevice(id);
    const p = await phone(id);
    p.send({ device_id: DEVICE, token: TOKEN });
    await h.next();
    h.ws.close(1000);
    expect((await p.closed()).code).toBe(CLOSE.offline);
    const later = await phone(id);
    later.send({ device_id: DEVICE, token: TOKEN });
    expect((await later.closed()).code).toBe(CLOSE.offline);
  });

  it("may send only binary frames of limited size", async () => {
    const id = newId();
    const h = await withDevice(id);
    const text = await phone(id);
    text.send({ device_id: DEVICE, token: TOKEN });
    await h.next();
    text.send("hello");
    expect((await text.closed()).code).toBe(CLOSE.bad);
    const big = await phone(id);
    big.send({ device_id: DEVICE, token: TOKEN });
    await big.next();
    big.send(new Uint8Array(LIMITS.frameBytes + 1));
    expect((await big.closed()).code).toBe(CLOSE.tooBig);
  });

  it("is dropped when it does not authenticate in time", async () => {
    const id = newId();
    await withDevice(id);
    const p = await phone(id);
    const stub = env.HOSTS.get(env.HOSTS.idFromName(id));
    await runInDurableObject(stub, async (_o, state) => {
      for (const ws of state.getWebSockets("phone")) ws.serializeAttachment({ ...ws.deserializeAttachment(), since: 0 });
    });
    await runDurableObjectAlarm(stub);
    expect((await p.closed()).code).toBe(CLOSE.timeout);
  });
});

describe("pairing", () => {
  const TAG = "a".repeat(43);

  it("lets one phone in with the open ticket, once", async () => {
    const id = newId();
    const h = await host(id);
    h.send({ t: "pairing", tag: TAG, expires_at: Date.now() + 60_000 });
    await sync(h);
    const p = await phone(id);
    p.send({ pair: TAG });
    expect(await h.next()).toMatchObject({ t: "open", pairing: true });
    expect(await p.next()).toEqual({ t: "ready" });
    const second = await phone(id);
    second.send({ pair: TAG });
    expect((await second.closed()).code).toBe(CLOSE.unauthorized);
  });

  it("drops the ticket after five wrong tags, and refuses expired ones", async () => {
    const id = newId();
    const h = await host(id);
    h.send({ t: "pairing", tag: TAG, expires_at: Date.now() + 60_000 });
    await sync(h);
    for (let i = 0; i < LIMITS.pairingTries; i++) {
      const p = await phone(id);
      p.send({ pair: "b".repeat(43) });
      expect((await p.closed()).code).toBe(CLOSE.unauthorized);
    }
    const late = await phone(id);
    late.send({ pair: TAG });
    expect((await late.closed()).code).toBe(CLOSE.unauthorized);

    h.send({ t: "pairing", tag: TAG, expires_at: Date.now() - 1 });
    await sync(h);
    const expired = await phone(id);
    expired.send({ pair: TAG });
    expect((await expired.closed()).code).toBe(CLOSE.unauthorized);
  });
});

describe("limits", () => {
  it("lets a phone address try 60 times a minute", async () => {
    const id = newId();
    const statuses = [];
    for (let i = 0; i < 62; i++) {
      const r = await SELF.fetch(`${BASE}/v1/connect/${id}`, { headers: { upgrade: "websocket", "cf-connecting-ip": "192.0.2.201" } });
      statuses.push(r.status);
      r.webSocket?.accept();
      r.webSocket?.close(1000);
    }
    expect(statuses.slice(0, 60).every((s) => s === 101)).toBe(true);
    expect(statuses.slice(60)).toEqual([429, 429]);
  });

  it("limits connection attempts per address", async () => {
    const statuses = [];
    for (let i = 0; i < 12; i++) {
      const r = await SELF.fetch(`${BASE}/v1/host/${newId()}`, {
        headers: { upgrade: "websocket", "cf-connecting-ip": "192.0.2.200", authorization: `Bearer ${SECRET}` },
      });
      statuses.push(r.status);
      r.webSocket?.accept();
      r.webSocket?.close(1000);
    }
    expect(statuses.slice(0, 10).every((s) => s === 101)).toBe(true);
    expect(statuses.slice(10)).toEqual([429, 429]);
  });
});


describe("encrypted recovery capsule", () => {
  const capsule = { v: 1, iv: "i".repeat(16), data: "ciphertext_123" };
  const writer = "w".repeat(43);
  const stranger = "x".repeat(43);
  const path = async () => "/v1/recovery/" + await sha256(newId());
  const request = (url, method = "GET", token, body) => SELF.fetch(BASE + url, {
    method,
    headers: { "cf-connecting-ip": "203.0.113." + (++n), ...(token ? { authorization: "Bearer " + token } : {}) },
    ...(body === undefined ? {} : { body: typeof body === "string" ? body : JSON.stringify(body) }),
  });

  it("returns 404 when missing and the same opaque capsule after a valid PUT", async () => {
    const url = await path();
    expect((await request(url)).status).toBe(404);
    expect((await request(url, "PUT", writer, capsule)).status).toBe(204);
    const got = await request(url);
    expect(got.status).toBe(200);
    expect(got.headers.get("cache-control")).toBe("no-store");
    expect(await got.json()).toEqual(capsule);
    const stub = env.HOSTS.get(env.HOSTS.idFromName("recovery:" + url.split("/").pop()));
    await runInDurableObject(stub, async (_o, state) => {
      const all = Object.fromEntries(await state.storage.list());
      expect(all).toEqual({ owner: await sha256(writer), capsule: JSON.stringify(capsule) });
      expect(JSON.stringify(all)).not.toContain(writer);
    });
  });

  it("refuses another writer's overwrite and deletion, then lets the owner delete", async () => {
    const url = await path();
    expect((await request(url, "PUT", writer, capsule)).status).toBe(204);
    expect((await request(url, "PUT", stranger, { ...capsule, data: "other_ciphertext" })).status).toBe(403);
    expect((await request(url, "DELETE", stranger)).status).toBe(403);
    expect(await (await request(url)).json()).toEqual(capsule);
    expect((await request(url, "DELETE", writer)).status).toBe(204);
    expect((await request(url)).status).toBe(404);
  });

  it("requires writer authentication for PUT and DELETE", async () => {
    const url = await path();
    expect((await request(url, "PUT", undefined, capsule)).status).toBe(403);
    expect((await request(url, "DELETE")).status).toBe(403);
    expect((await request(url, "PUT", "short", capsule)).status).toBe(403);
    expect((await request(url)).status).toBe(404);
  });

  it("rejects malformed capsules and oversized bodies without replacing a stored capsule", async () => {
    const url = await path();
    expect((await request(url, "PUT", writer, capsule)).status).toBe(204);
    for (const bad of ["{", "null", {}, { ...capsule, v: 2 }, { ...capsule, iv: "short" },
      { ...capsule, iv: 1111111111111111 }, { ...capsule, data: "" },
      { ...capsule, data: "bad+base64" }, { ...capsule, data: "a".repeat(6001) }]) {
      expect((await request(url, "PUT", writer, bad)).status).toBe(400);
    }
    expect((await request(url, "PUT", writer)).status).toBe(400);
    expect((await request(url, "PUT", writer, "x".repeat(8193))).status).toBe(413);
    expect(await (await request(url)).json()).toEqual(capsule);
  });
});

describe("revocation tombstones", () => {
  it("keeps an offline device revoked and never restores it after a wrong token", async () => {
    const id = newId();
    const h = await withDevice(id);
    h.send({ t: "devices", list: [] });
    await sync(h);
    for (const token of [TOKEN, "bad-token", TOKEN]) {
      const p = await phone(id);
      p.send({ device_id: DEVICE, token });
      expect((await p.closed()).code).toBe(CLOSE.revoked);
    }
    const unknown = await phone(id);
    unknown.send({ device_id: "device0000000000000009", token: TOKEN });
    expect((await unknown.closed()).code).toBe(CLOSE.unauthorized);
    const stub = env.HOSTS.get(env.HOSTS.idFromName(id));
    await runInDurableObject(stub, async (_o, state) => {
      expect(await state.storage.get("devices")).toEqual({});
      expect(await state.storage.get("revoked")).toEqual([DEVICE]);
      const all = JSON.stringify(Object.fromEntries(await state.storage.list()));
      expect(all).not.toContain(TOKEN);
      expect(all).not.toContain("bad-token");
    });
  });

  it("retains at most 1024 ids in latest-revocation order, including explicit offline revokes", async () => {
    const id = newId();
    const h = await host(id);
    const stub = env.HOSTS.get(env.HOSTS.idFromName(id));
    const ids = Array.from({ length: 1024 }, (_, i) => "olddev" + String(i).padStart(16, "0"));
    await runInDurableObject(stub, async (_o, state) => { await state.storage.put("revoked", ids); });
    h.send({ t: "revoke", device_id: ids[0] });
    h.send({ t: "revoke", device_id: DEVICE });
    h.send({ t: "revoke", device_id: "invalid" });
    await sync(h);
    await runInDurableObject(stub, async (_o, state) => {
      const revoked = await state.storage.get("revoked");
      expect(revoked.length).toBe(LIMITS.tombstones);
      expect(revoked).toEqual([...ids.slice(2), ids[0], DEVICE]);
      expect(new Set(revoked).size).toBe(1024);
    });
    const p = await phone(id);
    p.send({ device_id: DEVICE, token: TOKEN });
    expect((await p.closed()).code).toBe(CLOSE.revoked);
  });

  it("only accepts a re-added device with its host-provided current token", async () => {
    const id = newId();
    const h = await withDevice(id);
    h.send({ t: "revoke", device_id: DEVICE });
    await sync(h);
    h.send({ t: "devices", list: [{ device_id: DEVICE, token_sha256: await sha256("u".repeat(43)) }] });
    await sync(h);
    const wrong = await phone(id);
    wrong.send({ device_id: DEVICE, token: TOKEN });
    expect((await wrong.closed()).code).toBe(CLOSE.unauthorized);
    const valid = await phone(id);
    valid.send({ device_id: DEVICE, token: "u".repeat(43) });
    expect(await valid.next()).toEqual({ t: "ready" });
    expect(await h.next()).toMatchObject({ t: "open", device_id: DEVICE });
  });
});
