// The phone app's way in (app.henia.site): pairing from the QR link, setting up the lock,
// unlocking, and what happens when the computer removes this phone. Once open it hands the
// relay transport to the app and renders the usual session screens.
import { useCallback, useEffect, useRef, useState, type ReactNode } from 'react';
import { t } from '../i18n';
import { Icon, Mark } from '../components/ui';
import { setRemoteTransport } from '../transport';
import { WsTransport } from '../transport/ws';
import { CLOSE, pair, parsePairLink, phoneRetry, reusePaired, SecureSocket, type PairLink, type Paired } from './client';
import { kvClear, kvGet, kvPut, kvRead, kvReplace, kvSet } from './kv';
import { checkPin, createPasskey, discoverRecovery, IDLE_MS, makePin, MAX_PIN_TRIES, platformAvailable, validPin, verifyPasskey, type LockConfig, type RecoveryProof } from './lock';
import { forkRestored, restoreRecovery, saveRecovery } from './recovery';
import { generateKeyPair, type KeyPair } from './noise';
import { setConfirmer } from './presence';
import { syncPush } from './push';

type Screen = 'loading' | 'welcome' | 'pairing' | 'setup' | 'locked' | 'forgotten' | 'unsupported' | 'storage_error' | 'open';

const params = new URLSearchParams(globalThis.location?.search ?? '');
/** Screenshots and the browser preview: the screen to show over mock data. */
const demo = params.has('mock') ? ((params.get('gate') as Screen | null) ?? 'open') : null;

export function deviceName(ua = globalThis.navigator?.userAgent ?? ''): string {
  if (/iPhone/.test(ua)) return 'iPhone';
  if (/iPad/.test(ua)) return 'iPad';
  if (/Android/.test(ua)) return 'Android phone';
  return 'Phone';
}

/**
 * Safari on iPhone and iPad, not the installed app. There the app on the Home Screen keeps
 * its own storage, so a pairing made in Safari may not reach it: install first.
 */
export function iosBrowser(ua = globalThis.navigator?.userAgent ?? '', standalone = false): boolean {
  const ios = /iPhone|iPad|iPod/.test(ua) || (/Macintosh/.test(ua) && (globalThis.navigator?.maxTouchPoints ?? 0) > 1);
  return ios && !standalone;
}
const installed = () =>
  !!globalThis.matchMedia?.('(display-mode: standalone)').matches || (globalThis.navigator as { standalone?: boolean } | undefined)?.standalone === true;
/** The installed app and Safari pair as separate devices: say which one this is. */
const ownName = () => (installed() ? t('phone.appDevice', { name: deviceName() }) : deviceName());
const showInstallHint = params.has('ios') || iosBrowser(undefined, installed());

function InstallHint() {
  if (!showInstallHint) return null;
  return (
    <div className="alert acc nest gate-hint">
      <Icon name="phone" />
      <div className="grow"><b>{t('phone.iosTitle')}</b><p>{t('phone.iosText')}</p></div>
    </div>
  );
}

const supported = () => !!globalThis.crypto?.subtle && !!globalThis.indexedDB && typeof WebSocket !== 'undefined';

function Shell({ children }: { children: ReactNode }) {
  return (
    <div className="gate">
      <div className="gate-card nest">
        <span className="gate-mark"><Mark /></span>
        {children}
      </div>
    </div>
  );
}

/** A PIN field for the phone keypad. */
function PinField({ label, value, onChange, autoFocus }: { label: string; value: string; onChange: (v: string) => void; autoFocus?: boolean }) {
  return (
    <input
      className="input mono gate-pin"
      type="password"
      inputMode="numeric"
      autoComplete="off"
      aria-label={label}
      placeholder={label}
      maxLength={12}
      autoFocus={autoFocus}
      value={value}
      onChange={(e) => onChange(e.target.value.replace(/\D/g, ''))}
    />
  );
}

function SetupLock({ name, onDone }: { name: string; onDone: (c: LockConfig, proof?: RecoveryProof) => void }) {
  const [platform, setPlatform] = useState<boolean | null>(demo ? true : null);
  const [usePin, setUsePin] = useState(false);
  const [pin, setPin] = useState('');
  const [again, setAgain] = useState('');
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    if (!demo) void platformAvailable().then(setPlatform);
  }, []);
  const passkey = async () => {
    setError(null);
    try {
      let proof: RecoveryProof | undefined;
      const config = await createPasskey(name, (value) => { proof = value; });
      if (!proof && config.kind === 'webauthn') await verifyPasskey(config, (value) => { proof = value; });
      onDone(config, proof);
    } catch {
      setError(t('phone.lockFailed'));
    }
  };
  const savePin = async () => {
    if (!validPin(pin)) return setError(t('phone.pinShort'));
    if (pin !== again) return setError(t('phone.pinMismatch'));
    onDone(await makePin(pin));
  };
  return (
    <>
      <h2>{t('phone.lockTitle')}</h2>
      <p className="t2">{t('phone.lockText')}</p>
      {platform && !usePin ? (
        <>
          <button type="button" className="btn btn-primary" onClick={() => void passkey()}><Icon name="lock" />{t('phone.lockPasskey')}</button>
          <button type="button" className="btn btn-ghost btn-sm" onClick={() => setUsePin(true)}>{t('phone.lockUsePin')}</button>
        </>
      ) : platform === null ? (
        <p className="row gap-1 t3"><span className="spin" />{t('phone.checking')}</p>
      ) : (
        <>
          <PinField label={t('phone.pinNew')} value={pin} onChange={setPin} autoFocus />
          <PinField label={t('phone.pinAgain')} value={again} onChange={setAgain} />
          <button type="button" className="btn btn-primary" disabled={!pin || !again} onClick={() => void savePin()}>{t('phone.pinSave')}</button>
        </>
      )}
      {error && <p className="gate-err xs">{error}</p>}
    </>
  );
}

/** `onWrong` keeps the count of wrong PINs with the gate, so a new prompt does not reset it. */
function Unlock({ lock, onOpen, onForget, onWrong, title }: { lock: LockConfig; onOpen: (c: LockConfig, proof?: RecoveryProof) => void; onForget: () => void; onWrong: (c: LockConfig) => void; title?: string }) {
  const [pin, setPin] = useState('');
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const passkey = useCallback(async () => {
    if (lock.kind !== 'webauthn') return;
    setError(null);
    try {
      let proof: RecoveryProof | undefined;
      if (await verifyPasskey(lock, (value) => { proof = value; })) onOpen(lock, proof);
      else setError(t('phone.unlockFailed'));
    } catch {
      setError(t('phone.unlockFailed'));
    }
  }, [lock, onOpen]);
  const tryPin = async () => {
    if (lock.kind !== 'pin') return;
    setBusy(true);
    // The stored count wins when it is higher: wrong PINs never go uncounted.
    const stored = await kvGet<LockConfig>('lock');
    const current = stored?.kind === 'pin' && stored.wrong > lock.wrong ? stored : lock;
    const r = await checkPin(current, pin);
    setBusy(false);
    setPin('');
    if (r.ok) return onOpen(r.config);
    if (r.forget) return onForget();
    await kvSet('lock', r.config);
    onWrong(r.config);
    setError(t('phone.pinWrong', { left: MAX_PIN_TRIES - (r.config.kind === 'pin' ? r.config.wrong : 0) }));
  };
  return (
    <>
      <h2>{title ?? t('phone.lockedTitle')}</h2>
      {lock.kind === 'webauthn' ? (
        <button type="button" className="btn btn-primary" autoFocus onClick={() => void passkey()}><Icon name="lock" />{t('phone.unlock')}</button>
      ) : (
        <form className="col gap-2" onSubmit={(e) => { e.preventDefault(); void tryPin(); }}>
          <PinField label={t('phone.pin')} value={pin} onChange={setPin} autoFocus />
          <button type="submit" className="btn btn-primary" disabled={!validPin(pin) || busy}>{busy ? <span className="spin" /> : <Icon name="lock" />}{t('phone.unlock')}</button>
        </form>
      )}
      {error && <p className="gate-err xs">{error}</p>}
    </>
  );
}

export function Gate({ children }: { children: ReactNode }) {
  const [screen, setScreen] = useState<Screen>(demo ?? (supported() ? 'loading' : 'unsupported'));
  const [link, setLink] = useState<PairLink | null>(null);
  const [name, setName] = useState(ownName);
  const [pasted, setPasted] = useState('');
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [recovery, setRecovery] = useState<'saving' | 'saved' | 'failed' | null>(null);
  const [recoveryDismissed, dismissRecovery] = useState(false);
  const [lock, setLock] = useState<LockConfig | null>(demo ? { kind: 'webauthn', credentialId: '' } : null);
  /** A lock asked for in the middle of using the app (idle, or before Allow once). */
  const [relock, setRelock] = useState<null | { reason: 'idle' | 'allow'; done?: (ok: boolean) => void }>(null);
  const relocked = useRef(false);
  useEffect(() => {
    relocked.current = relock !== null;
  }, [relock]);
  const keys = useRef<{ device: KeyPair; paired: Paired } | null>(null);
  const started = useRef(false);
  const connection = useRef<WsTransport | null>(null);
  const lastTouch = useRef(0);

  // The installable app: works offline to a "computer offline" state, updates with each release.
  useEffect(() => {
    if (demo || !('serviceWorker' in navigator) || location.protocol !== 'https:') return;
    void navigator.serviceWorker.register('/sw.js').catch(() => undefined);
  }, []);

  useEffect(() => {
    if (demo || !supported()) return;
    void (async () => {
      const fromLink = parsePairLink(location.href);
      if (fromLink) {
        // The secret leaves the address bar and the history at once.
        history.replaceState(null, '', location.pathname);
      }
      const [paired, device, saved] = await kvRead(['paired', 'device', 'lock']) as [Paired | undefined, KeyPair | undefined, LockConfig | undefined];
      if (fromLink && (!device || !reusePaired(paired, fromLink))) {
        setLink(fromLink);
        return setScreen('pairing');
      }
      if (!paired || !device) return setScreen('welcome');
      keys.current = { device, paired };
      if (!saved) return setScreen('setup');
      setLock(saved);
      setScreen('locked');
    })().catch(() => { setError(t('phone.storageFailed')); setScreen('storage_error'); });
  }, []);

  // A phone restored with a passkey uses the identity of the phone that saved it; until it has
  // a device of its own, revoking either in settings would end both. Pairing marks `own`.
  const becomeOwnDevice = useCallback(async (transport: WsTransport) => {
    try {
      if (await kvGet<boolean>('own')) return;
      if (transport.state !== 'open') await new Promise<void>((resolve) => {
        const off = transport.onState((state) => { if (state === 'open') { off(); resolve(); } });
      });
      const current = keys.current;
      if (!current) return;
      const own = await forkRestored(current.paired, transport, ownName());
      await kvPut([['paired', own.paired], ['device', own.device], ['own', true]]);
      keys.current = own;
      transport.reconnectNow(true);
    } catch (e) {
      // Already its own device (paired before this check existed): never ask again.
      if (e instanceof Error && /Not allowed/.test(e.message)) await kvPut([['own', true]]).catch(() => undefined);
    }
  }, []);

  const forget = useCallback(async () => {
    connection.current?.close();
    await kvClear();
    keys.current = null;
    setLock(null);
    setScreen('forgotten');
  }, []);

  const open = useCallback(
    async (config: LockConfig, proof?: RecoveryProof) => {
      try { await kvSet('lock', config); }
      catch { setError(t('phone.storageFailed')); setScreen('storage_error'); return; }
      setLock(config);
      lastTouch.current = Date.now();
      setRelock(null);
      setScreen('open');
      const persistRecovery = (transport: WsTransport) => {
        if (!proof || !keys.current) return;
        const pending = proof;
        const paired = keys.current.paired;
        setRecovery('saving');
        void (async () => {
          try {
            if (transport.state !== 'open') await new Promise<void>((resolve, reject) => {
              const off = transport.onState((state) => { if (state === 'open') { clearTimeout(timer); off(); resolve(); } });
              const timer = setTimeout(() => { off(); reject(new Error('Computer offline')); }, 30000);
            });
            await saveRecovery(paired, pending, transport);
            setRecovery('saved');
          } catch { setRecovery('failed'); }
          finally { pending.secret.fill(0); }
        })();
      };
      if (started.current) {
        if (connection.current?.state !== 'open') connection.current?.reconnectNow(true);
        if (connection.current) persistRecovery(connection.current);
        return;
      }
      if (!keys.current) return;
      started.current = true;
      const { device, paired } = keys.current;
      // Built from the current keys: a restored phone swaps in a device of its own below.
      const socket = () => {
        const current = keys.current ?? { device, paired };
        return new SecureSocket(current.paired, current.device, (code) => code === CLOSE.revoked && void forget());
      };
      const transport = new WsTransport('', socket, phoneRetry);
      connection.current = transport;
      // Back on screen or back online: try at once instead of waiting out the pause.
      const now = () => document.visibilityState === 'visible' && transport.reconnectNow(true);
      document.addEventListener('visibilitychange', now);
      addEventListener('online', now);
      addEventListener('pageshow', now);
      setRemoteTransport(transport);
      // A computer older than notifications refuses; there is nothing to tell the user.
      transport.onState((state) => {
        if (state === 'open') void syncPush(transport).catch(() => undefined);
      });
      persistRecovery(transport);
      void becomeOwnDevice(transport);
    },
    [forget, becomeOwnDevice],
  );

  // Lock again after 15 minutes without a touch.
  useEffect(() => {
    if (screen !== 'open' || demo) return;
    const touch = () => (lastTouch.current = Date.now());
    const check = () => {
      if (Date.now() - lastTouch.current > IDLE_MS) setRelock((r) => r ?? { reason: 'idle' });
    };
    const events = ['pointerdown', 'keydown', 'touchstart'] as const;
    events.forEach((e) => addEventListener(e, touch, { passive: true }));
    document.addEventListener('visibilitychange', check);
    const timer = setInterval(check, 30_000);
    return () => {
      events.forEach((e) => removeEventListener(e, touch));
      document.removeEventListener('visibilitychange', check);
      clearInterval(timer);
    };
  }, [screen]);

  // Before Allow once: the passkey prompt, or the PIN screen.
  useEffect(() => {
    if (!lock || demo) return;
    setConfirmer(async () => {
      // While locked (after idle), nothing is allowed: unlock first, then answer.
      if (relocked.current) return false;
      if (lock.kind === 'webauthn') {
        try {
          return await verifyPasskey(lock);
        } catch {
          return false;
        }
      }
      return new Promise<boolean>((done) => setRelock((r) => r ?? { reason: 'allow', done }));
    });
  }, [lock]);

  const doPair = async () => {
    if (!link) return;
    setBusy(true);
    setError(null);
    try {
      const device = await generateKeyPair();
      const paired = await pair(link, device, name.trim() || deviceName());
      await kvReplace([['device', device], ['paired', paired], ['own', true]]);
      void navigator.storage?.persist?.().catch(() => false);
      // The page already handed out a transport for the old pairing: start afresh, the
      // new pairing waits in storage and the lock is set up after the reload.
      if (started.current) return location.reload();
      keys.current = { device, paired };
      setScreen('setup');
    } catch (e) {
      setError(e instanceof Error && /offline|reach/i.test(e.message) ? t('phone.pairOffline') : t('phone.pairFailed'));
    } finally {
      setBusy(false);
    }
  };

  const restore = async () => {
    setBusy(true); setError(null);
    try {
      const proof = await discoverRecovery();
      try {
        const saved = await restoreRecovery(proof);
        const config: LockConfig = { kind: 'webauthn', credentialId: proof.credentialId };
        await kvReplace([['paired', saved.paired], ['device', saved.device], ['lock', config], ['recovery', { tag: saved.tag, writer: saved.writer }]]);
        if (started.current) return location.reload();
        keys.current = { paired: saved.paired, device: saved.device };
        await open(config);
        setRecovery('saved');
      } finally { proof.secret.fill(0); }
    } catch { setError(t('phone.recoveryFailed')); }
    finally { setBusy(false); }
  };

  const enableRecovery = async () => {
    setBusy(true);
    try {
      let proof: RecoveryProof | undefined;
      const config = await createPasskey(name, (value) => { proof = value; });
      if (!proof && config.kind === 'webauthn') await verifyPasskey(config, (value) => { proof = value; });
      if (!proof) throw new Error('PRF unavailable');
      await open(config, proof);
    } catch { setRecovery('failed'); }
    finally { setBusy(false); }
  };

  if (screen === 'open') {
    return (
      <>
        {/* Nothing behind the lock can be reached: no focus, no shortcuts, no clicks. */}
        <div className="gate-app" inert={relock !== null}>{children}</div>
        {!demo && !relock && !recoveryDismissed && recovery !== 'saved' && (
          <div className="phone-recovery nest" role="status">
            <span className="xs">{t(recovery === 'saving' ? 'phone.recoverySaving' : recovery === 'failed' ? 'phone.recoveryFailed' : 'phone.recoveryNote')}</span>
            <button className="btn btn-sm" disabled={busy || recovery === 'saving'} onClick={() => void enableRecovery()}>{t('phone.recoverySave')}</button>
            <button className="btn btn-ghost btn-sm" onClick={() => dismissRecovery(true)}>{t('phone.cancel')}</button>
          </div>
        )}
        {relock && lock && (
          <div className="gate gate-over" role="dialog" aria-modal="true">
            <div className="gate-card nest">
              <span className="gate-mark"><Mark /></span>
              <Unlock
                lock={lock}
                title={relock.reason === 'allow' ? t('phone.confirmTitle') : undefined}
                onWrong={setLock}
                onOpen={(c, proof) => {
                  relock.done?.(true);
                  void open(c, proof);
                }}
                onForget={() => {
                  relock.done?.(false);
                  void forget();
                }}
              />
              {relock.reason === 'allow' && (
                <button type="button" className="btn btn-ghost btn-sm" onClick={() => { relock.done?.(false); setRelock((r) => (r?.reason === 'allow' ? null : r)); }}>{t('phone.cancel')}</button>
              )}
            </div>
          </div>
        )}
      </>
    );
  }

  return (
    <Shell>
      {screen === 'loading' && <span className="spin" />}
      {screen === 'storage_error' && <><h2>{t('phone.storageTitle')}</h2><p>{error}</p><button className="btn btn-primary" onClick={() => location.reload()}>{t('phone.retryStorage')}</button></>}
      {screen === 'unsupported' && (
        <>
          <h2>{t('phone.unsupportedTitle')}</h2>
          <p className="t2">{t('phone.unsupportedText')}</p>
        </>
      )}
      {(screen === 'welcome' || screen === 'forgotten') && (
        <>
          <h2>{screen === 'forgotten' ? t('phone.forgottenTitle') : t('phone.welcomeTitle')}</h2>
          <p className="t2">{screen === 'forgotten' ? t('phone.forgottenText') : t('phone.welcomeText')}</p>
          <InstallHint />
          <button type="button" className="btn btn-primary" disabled={busy} onClick={() => void restore()}>{busy ? <span className="spin" /> : <Icon name="lock" />}{t('phone.recoveryRestore')}</button>
          <ol className="gate-steps t2">
            <li>{t('phone.step1')}</li>
            <li>{t('phone.step2')}</li>
            <li>{t('phone.step3')}</li>
          </ol>
          <form
            className="col gap-2"
            onSubmit={(e) => {
              e.preventDefault();
              const l = parsePairLink(pasted.trim());
              if (!l) return setError(t('phone.linkBad'));
              setError(null);
              setLink(l);
              setScreen('pairing');
            }}
          >
            <input className="input" aria-label={t('phone.linkLabel')} placeholder={t('phone.linkLabel')} value={pasted} onChange={(e) => setPasted(e.target.value)} />
            <button type="submit" className="btn btn-secondary" disabled={!pasted.trim()}>{t('phone.linkUse')}</button>
          </form>
          {error && <p className="gate-err xs">{error}</p>}
        </>
      )}
      {screen === 'pairing' && (
        <>
          <h2>{t('phone.pairTitle')}</h2>
          <p className="t2">{t('phone.pairText')}</p>
          <InstallHint />
          <label className="col gap-1 xs t2">
            {t('phone.nameLabel')}
            <input className="input" value={name} maxLength={60} onChange={(e) => setName(e.target.value)} />
          </label>
          <button type="button" className="btn btn-primary" disabled={busy} onClick={() => void doPair()}>{busy ? <span className="spin" /> : <Icon name="phone" />}{t('phone.pairButton')}</button>
          {error && <p className="gate-err xs">{error}</p>}
          <p className="xs t3 row gap-1"><Icon name="lock" size="sm" />{t('phone.pairNote')}</p>
        </>
      )}
      {screen === 'setup' && <SetupLock name={name} onDone={open} />}
      {screen === 'locked' && lock && <Unlock lock={lock} onOpen={open} onForget={() => void forget()} onWrong={setLock} />}
    </Shell>
  );
}
