// Dictation: the microphone is recorded here as 16 kHz mono samples and the shell turns
// them into text, locally with whisper.cpp or through a Whisper API. In a browser without
// the shell a stand-in answers, so the screens can be shown.
import { create } from 'zustand';
import { isDesktop } from '../transport';
import { localeTag } from '../i18n';

export type Engine = 'local' | 'api';

export interface VoiceSettings {
  engine: Engine;
  model: string;
  /** `auto`, or `ui` for the language of the interface. */
  language: string;
  api_base_url: string;
  api_model: string;
}

export interface Progress {
  model: string;
  received: number;
  total: number;
  state: 'downloading' | 'done' | 'failed' | 'cancelled';
  error: string | null;
}

export interface VoiceStatus {
  settings: VoiceSettings;
  local: boolean;
  models: { id: string; size: number; installed: boolean }[];
  downloading: Progress | null;
  api_key_set: boolean;
}

/** The shell does the work; the stand-in only on demo data (screenshots), never on a phone or a bare core. */
export const VOICE_DEMO = !isDesktop && (new URLSearchParams(globalThis.location?.search ?? '').has('mock') || import.meta.env.VITE_TRANSPORT === 'mock');
export const voiceAvailable = isDesktop || VOICE_DEMO;

/** Ready to dictate without asking anything first. */
export const ready = (s: VoiceStatus) => (s.settings.engine === 'local' ? s.local && s.models.some((m) => m.id === s.settings.model && m.installed) : !!s.settings.api_base_url);

// ---------- The shell, or a stand-in ----------

const invoke = async <T,>(command: string, args?: unknown, options?: { headers: Record<string, string> }) =>
  (await import('@tauri-apps/api/core')).invoke<T>(command, args as Record<string, unknown>, options);

const demo: VoiceStatus = {
  settings: { engine: 'local', model: 'base', language: 'auto', api_base_url: 'https://api.openai.com/v1', api_model: 'whisper-1' },
  local: true,
  models: [
    { id: 'base', size: 59_707_625, installed: false },
    { id: 'small', size: 190_085_487, installed: false },
  ],
  downloading: null,
  api_key_set: false,
};
let demoTimer = 0;

const backend = {
  status: (): Promise<VoiceStatus> => (isDesktop ? invoke('voice_status') : Promise.resolve(structuredClone(demo))),
  save: (settings: VoiceSettings, apiKey?: string | null): Promise<VoiceStatus> => {
    if (isDesktop) return invoke('voice_set_settings', { settings, apiKey: apiKey ?? null });
    demo.settings = settings;
    demo.api_key_set = apiKey === undefined || apiKey === null ? demo.api_key_set : !!apiKey;
    return Promise.resolve(structuredClone(demo));
  },
  download: (model: string): Promise<void> => {
    if (isDesktop) return invoke('voice_download', { model });
    // The stand-in: a slow, steady download that stops at 64% for the screenshot.
    const total = demo.models.find((m) => m.id === model)!.size;
    let received = 0;
    clearInterval(demoTimer);
    demoTimer = window.setInterval(() => {
      received = Math.min(Math.round(total * 0.64), received + total / 20);
      onProgress({ model, received, total, state: 'downloading', error: null });
      if (received >= total * 0.64) clearInterval(demoTimer);
    }, 120);
    return new Promise(() => undefined);
  },
  cancel: () => (isDesktop ? invoke<void>('voice_cancel_download') : Promise.resolve(clearInterval(demoTimer))),
  remove: (model: string): Promise<VoiceStatus> => (isDesktop ? invoke('voice_delete_model', { model }) : Promise.resolve(structuredClone(demo))),
  transcribe: (pcm: Float32Array, language: string): Promise<string> =>
    isDesktop ? invoke('voice_transcribe', new Uint8Array(pcm.buffer, pcm.byteOffset, pcm.byteLength), { headers: { 'x-language': language } }) : Promise.resolve('Run the tests and fix what fails.'),
};

// ---------- State ----------

type Phase = 'idle' | 'recording' | 'transcribing';

interface VoiceState {
  status: VoiceStatus | null;
  progress: Progress | null;
  phase: Phase;
  /** Loudness of the microphone, 0 to 1, while recording. */
  level: number;
  startedAt: number;
  error: string | null;
  /** The first-use dialog: pick and download a model. */
  setup: boolean;
}

export const useVoice = create<VoiceState>(() => ({ status: null, progress: null, phase: 'idle', level: 0, startedAt: 0, error: null, setup: false }));

function onProgress(p: Progress) {
  useVoice.setState({ progress: p.state === 'downloading' ? p : null, error: p.state === 'failed' ? p.error : null });
  if (p.state === 'done') void loadVoice();
}

let listening = false;
export async function loadVoice(): Promise<VoiceStatus> {
  if (isDesktop && !listening) {
    listening = true;
    const { listen } = await import('@tauri-apps/api/event');
    await listen<Progress>('voice:download', (e) => onProgress(e.payload));
  }
  const status = await backend.status();
  useVoice.setState({ status, progress: status.downloading });
  return status;
}

export async function saveVoice(settings: VoiceSettings, apiKey?: string | null) {
  useVoice.setState({ status: await backend.save(settings, apiKey) });
}

export async function downloadModel(model: string) {
  useVoice.setState({ error: null });
  try {
    await backend.download(model);
  } catch (error) {
    useVoice.setState({ error: String(error), progress: null });
  }
}

export const cancelDownload = () => void backend.cancel();
export async function deleteModel(model: string) {
  useVoice.setState({ status: await backend.remove(model) });
}

// ---------- Recording ----------

const RATE = 16_000;
let rec: { stream: MediaStream; ctx: AudioContext; node: ScriptProcessorNode; chunks: Float32Array[] } | null = null;

async function startRecording() {
  const stream = await navigator.mediaDevices.getUserMedia({ audio: { channelCount: 1, echoCancellation: true, noiseSuppression: true } });
  // The context resamples the microphone to 16 kHz, what Whisper wants.
  const ctx = new AudioContext({ sampleRate: RATE });
  const source = ctx.createMediaStreamSource(stream);
  const node = ctx.createScriptProcessor(4096, 1, 1);
  const chunks: Float32Array[] = [];
  node.onaudioprocess = (e) => {
    const data = e.inputBuffer.getChannelData(0);
    chunks.push(new Float32Array(data));
    let sum = 0;
    for (const v of data) sum += v * v;
    useVoice.setState({ level: Math.min(1, Math.sqrt(sum / data.length) * 6) });
  };
  source.connect(node);
  node.connect(ctx.destination);
  rec = { stream, ctx, node, chunks };
  useVoice.setState({ phase: 'recording', startedAt: Date.now(), error: null, level: 0 });
}

function stopRecording(): Float32Array {
  if (!rec) return new Float32Array();
  const { stream, ctx, node, chunks } = rec;
  rec = null;
  node.disconnect();
  stream.getTracks().forEach((t) => t.stop());
  void ctx.close();
  const out = new Float32Array(chunks.reduce((n, c) => n + c.length, 0));
  let at = 0;
  for (const c of chunks) {
    out.set(c, at);
    at += c.length;
  }
  return out;
}

/** The language to recognize: detected, or the language of the interface. */
export const recognitionLanguage = (s: VoiceSettings) => (s.language === 'ui' ? localeTag().split('-')[0].toLowerCase() : 'auto');

/**
 * Starts dictation, or stops it and returns the text. The first time, with nothing to
 * recognize with yet, it opens the setup dialog instead.
 */
export async function toggleDictation(): Promise<string | null> {
  const { phase } = useVoice.getState();
  if (phase === 'transcribing') return null;
  if (phase === 'recording') {
    const pcm = stopRecording();
    if (pcm.length < RATE / 4) {
      useVoice.setState({ phase: 'idle', level: 0 });
      return null;
    }
    useVoice.setState({ phase: 'transcribing', level: 0 });
    try {
      const status = useVoice.getState().status ?? (await loadVoice());
      const text = await backend.transcribe(pcm, recognitionLanguage(status.settings));
      useVoice.setState({ phase: 'idle' });
      return text || null;
    } catch (error) {
      useVoice.setState({ phase: 'idle', error: String(error) });
      return null;
    }
  }
  const status = await loadVoice();
  if (!ready(status)) {
    useVoice.setState({ setup: true });
    return null;
  }
  try {
    await startRecording();
  } catch (error) {
    useVoice.setState({ phase: 'idle', error: error instanceof DOMException && error.name === 'NotAllowedError' ? 'denied' : String(error) });
  }
  return null;
}
