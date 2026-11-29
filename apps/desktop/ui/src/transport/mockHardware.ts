// The demo's hardware: serial ports with a board guessed on each, one open by the agent
// that prints a temperature and a humidity, the monitor's own ports printing live while
// open, and a session that flashed an ESP32, looked at it with the camera, read its MQTT
// telemetry and ran it in Wokwi first.
import type { Command, Event, ResponseData, ToolResult } from '../protocol/types';
import type { HardwareStatus } from '@protocol/HardwareStatus';
import type { SerialLine } from '@protocol/SerialLine';
import type { SerialPortInfo } from '@protocol/SerialPortInfo';
import type { MqttMessage } from '@protocol/MqttMessage';
import { demoImage } from '../lib/demoImages';
import type { Script } from './mock';

export const HARDWARE_SESSION = 'demo-22';
/** `?hw`: the hardware demo session, its open port and its MQTT link. Off by default, so other shots stay as they are. */
export const HARDWARE_DEMO = new URLSearchParams(globalThis.location?.search ?? '').has('hw');

/** What a hardware call asks the user, as the core words it; `null` when it only reads. */
export function hardwareAsk(name: string, args: Record<string, unknown>): string | null {
  const s = (key: string) => (typeof args[key] === 'string' ? (args[key] as string) : '');
  if (name === 'serial' && s('action') === 'write') return `Send to ${s('port')}: "${s('text') || s('hex')}"`;
  if (name === 'firmware' && ['upload', 'erase', 'run', 'exec', 'copy', 'reset'].includes(s('action'))) return `Flash ${s('port') || s('chip')} with ${s('toolchain')}`;
  if (name === 'camera' && s('action') === 'capture') return typeof args.count === 'number' && args.count > 1 ? `Take ${args.count} pictures with camera ${Number(args.camera ?? 0)}, ${Number(args.interval_ms ?? 500)} ms apart` : `Take a picture with camera ${Number(args.camera ?? 0)}`;
  if (name === 'mqtt' && s('action') === 'publish') return `Publish to ${s('topic')} on 192.168.1.10:1883: ${s('payload')}`;
  if (name === 'simulator' && s('action') === 'start') return `Start the ${s('simulator')} simulator: ${s('path')}`;
  return null;
}

const hex = (text: string) => [...new TextEncoder().encode(text)].map((b) => b.toString(16).toUpperCase().padStart(2, '0')).join(' ');

/** A line of the board: `temp:..,hum:..` with its numbers, or plain text. */
function line(at: number, text: string, dir: 'rx' | 'tx' = 'rx'): SerialLine {
  const values = dir === 'rx' && /^temp:/.test(text) ? text.split(',').map((p) => ({ key: p.split(':')[0], value: Number(p.split(':')[1]) })) : [];
  return { at, dir, text, hex: hex(text), values };
}

const reading = (i: number) => `temp:${(23.4 + 1.6 * Math.sin(i / 9)).toFixed(2)},hum:${(41 + 5 * Math.cos(i / 14)).toFixed(1)}`;

/** What the agent's board printed: the boot, then a reading every quarter second. */
function boardHistory(end: number): SerialLine[] {
  const count = 160;
  const start = end - count * 250;
  const boot = ['ESP-ROM:esp32s3-20210327', 'Build:Mar 27 2021', 'rst:0x1 (POWERON),boot:0x8 (SPI_FAST_FLASH_BOOT)', 'Plant waterer 0.4 starting', 'Wi-Fi connected, IP 192.168.1.42', 'MQTT connected to 192.168.1.10:1883'];
  return [...boot.map((t, i) => line(start - (boot.length - i) * 40, t)), ...Array.from({ length: count }, (_, i) => line(start + i * 250, reading(i)))];
}

const PORTS: SerialPortInfo[] = [
  { name: 'COM5', kind: 'usb', vid: 0x303a, pid: 0x1001, serial_number: 'F4:12:FA:43:5C:10', manufacturer: 'Espressif', product: 'USB JTAG/serial debug unit', board: 'ESP32-S3 or ESP32-C3 (built-in USB)', baud: 115200 },
  { name: 'COM3', kind: 'usb', vid: 0x2341, pid: 0x0043, serial_number: '85735313932351E0A1C1', manufacturer: 'Arduino LLC', product: null, board: 'Arduino Uno', baud: null },
  { name: 'COM7', kind: 'unknown', vid: null, pid: null, serial_number: null, manufacturer: null, product: null, board: null, baud: null },
];

export class HardwareMock {
  private status: HardwareStatus;
  private lines = new Map<string, SerialLine[]>();
  private timers = new Map<string, ReturnType<typeof setInterval>>();
  private ticks = 0;
  private telemetry: ReturnType<typeof setInterval> | null = null;

  constructor(private broadcast: (event: Event) => void) {
    const now = Date.now();
    this.status = { ports: [], simulators: [], mqtt: [] };
    if (!HARDWARE_DEMO) return;
    this.lines.set('COM5', boardHistory(now));
    this.status = {
      ports: [{ port: 'COM5', baud: 115200, session_id: HARDWARE_SESSION, board: PORTS[0].board }],
      simulators: [],
      mqtt: [{ broker: '192.168.1.10:1883', session_id: HARDWARE_SESSION, topics: ['garden/#'] }],
    };
  }

  /** The MQTT link's telemetry, live: what came lately at once, then a reading now and then. */
  private startTelemetry() {
    if (this.telemetry || !this.status.mqtt.length) return;
    const link = this.status.mqtt[0];
    const send = (messages: MqttMessage[]) => this.broadcast({ type: 'MqttData', broker: link.broker, session_id: link.session_id, messages });
    setTimeout(() => send(mqttMessages(Date.now()).filter((m) => !m.sent)), 0);
    let n = 24;
    this.telemetry = setInterval(() => {
      if (!this.status.mqtt.length) return;
      send(mqttMessages(Date.now() + 5000).filter((m) => !m.sent).slice(-2).map((m) => ({ ...m, at: Date.now(), payload: m.topic.endsWith('soil') ? `{"moisture":${(48 + Math.sin(n / 3)).toFixed(1)}}` : (23.2 + Math.sin(n++ / 4)).toFixed(2) })));
    }, 1000);
  }

  private changed() {
    this.broadcast({ type: 'HardwareUpdated', hardware: this.status });
    return { type: 'Hardware' as const, hardware: this.status };
  }

  private push(port: string, lines: SerialLine[]) {
    const list = [...(this.lines.get(port) ?? []), ...lines].slice(-2000);
    this.lines.set(port, list);
    this.broadcast({ type: 'SerialData', port, lines });
  }

  private stop(port: string) {
    clearInterval(this.timers.get(port));
    this.timers.delete(port);
  }

  handle(cmd: Command): ResponseData | null {
    switch (cmd.type) {
      case 'GetHardware':
        this.startTelemetry();
        return { type: 'Hardware', hardware: this.status };
      case 'ListSerialPorts':
        return { type: 'SerialPorts', ports: PORTS.map((p) => ({ ...p, baud: this.status.ports.find((o) => o.port === p.name)?.baud ?? null })) };
      case 'SerialHistory':
        return { type: 'SerialLines', port: cmd.port, lines: this.lines.get(cmd.port) ?? [] };
      case 'OpenSerial': {
        const taken = this.status.ports.find((p) => p.port === cmd.port);
        if (taken) throw new Error(`${cmd.port} is open in ${taken.session_id ? 'an agent session' : 'the serial monitor'}. One program at a time can use a port: close it there first.`);
        if (!PORTS.some((p) => p.name === cmd.port && p.kind === 'usb')) throw new Error(`${cmd.port} is busy: another program has it open. Close it there and try again.`);
        this.status = { ...this.status, ports: [...this.status.ports, { port: cmd.port, baud: cmd.baud, session_id: null, board: PORTS.find((p) => p.name === cmd.port)?.board ?? null }] };
        this.push(cmd.port, [line(Date.now(), 'Uno ready')]);
        this.timers.set(cmd.port, setInterval(() => this.push(cmd.port, [line(Date.now(), reading(this.ticks++))]), 250));
        return this.changed();
      }
      case 'CloseSerial':
        this.stop(cmd.port);
        this.status = { ...this.status, ports: this.status.ports.filter((p) => p.port !== cmd.port) };
        return this.changed();
      case 'WriteSerial': {
        if (!this.status.ports.some((p) => p.port === cmd.port)) throw new Error(`${cmd.port} is not open.`);
        const ending = { lf: '\n', cr: '\r', cr_lf: '\r\n', none: '' }[cmd.ending];
        const sent = line(Date.now(), cmd.text, 'tx');
        sent.hex = hex(cmd.text + ending);
        this.push(cmd.port, [sent, line(Date.now() + 40, `ok ${cmd.text}`)]);
        return { type: 'Ok' };
      }
      case 'StopAllHardware':
        for (const port of [...this.timers.keys()]) this.stop(port);
        if (this.telemetry) clearInterval(this.telemetry);
        this.telemetry = null;
        this.status = { ports: [], simulators: [], mqtt: [] };
        return this.changed();
      default:
        return null;
    }
  }
}

// ---------- The demo session ----------

const DIR = 'C:\\Tools\\Henia\\data\\attachments\\demo-22';
const CAMERA_SHOTS = [1, 2, 3].map((i) => `${DIR}\\camera\\shot-${i}.png`);
const WOKWI_SHOT = `${DIR}\\simulator\\wokwi-1.png`;

function picture(w: number, h: number, body: string): string {
  return `data:image/svg+xml;utf8,${encodeURIComponent(`<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${w} ${h}" width="${w}" height="${h}">${body}</svg>`)}`;
}

/** A board on a desk: an ESP32 with its LED on (or off), a pump and a soil sensor. */
const desk = (led: boolean, pump: number) =>
  picture(1600, 1200, `<rect width="1600" height="1200" fill="#3A332C"/><rect x="0" y="760" width="1600" height="440" fill="#5B4A3A"/>`
    + `<rect x="420" y="380" width="620" height="300" rx="18" fill="#1D2B3A"/><rect x="460" y="420" width="180" height="120" rx="6" fill="#C9CED6"/><rect x="980" y="500" width="70" height="60" rx="6" fill="#B7BCC3"/>`
    + `<circle cx="900" cy="440" r="${led ? 26 : 14}" fill="${led ? '#7CFF8A' : '#2C4A33'}"/>${led ? '<circle cx="900" cy="440" r="70" fill="#7CFF8A" opacity=".25"/>' : ''}`
    + `<rect x="1180" y="430" width="240" height="320" rx="20" fill="#2F6E8C"/><rect x="1240" y="${470 + pump}" width="120" height="${250 - pump}" rx="10" fill="#8FD3F2"/>`
    + `<rect x="200" y="620" width="60" height="320" rx="10" fill="#C8A35A"/><path d="M260 700C340 700 380 640 460 640" stroke="#E7E2D8" stroke-width="10" fill="none"/>`);
CAMERA_SHOTS.forEach((path, i) => demoImage(path, desk(i !== 1, i * 40)));
demoImage(
  WOKWI_SHOT,
  picture(960, 640, `<rect width="960" height="640" fill="#F4F6F8"/><rect x="300" y="160" width="360" height="240" rx="16" fill="#1F3A5A"/><text x="330" y="210" font-family="Consolas, monospace" font-size="22" fill="#E8F1FA">ESP32-S3 DevKitC</text>`
    + `<circle cx="720" cy="220" r="26" fill="#2ED159"/><circle cx="720" cy="220" r="60" fill="#2ED159" opacity=".2"/><rect x="120" y="440" width="220" height="110" rx="10" fill="#FFFFFF" stroke="#C5CDD6"/><text x="140" y="485" font-family="Consolas, monospace" font-size="20" fill="#26323D">DHT22</text><text x="140" y="520" font-family="Consolas, monospace" font-size="18" fill="#5B6773">23.8 C  41 %</text>`
    + `<path d="M340 495H470V400" stroke="#E0A030" stroke-width="5" fill="none"/><path d="M660 220H694" stroke="#2C7BE5" stroke-width="5"/>`),
);

const out = (output: string, exit_code = 0): ToolResult => ({ kind: 'command', output, exit_code, timed_out: false, truncated: false });

const PIO_UPLOAD = `$ pio run -e esp32-s3-devkitc-1 -t upload --upload-port COM5
Processing esp32-s3-devkitc-1 (platform: espressif32; board: esp32-s3-devkitc-1; framework: arduino)
Checking size .pio\\build\\esp32-s3-devkitc-1\\firmware.elf
RAM:   [=         ]   6.1% (used 19984 bytes from 327680 bytes)
Flash: [==        ]  22.7% (used 297561 bytes from 1310720 bytes)
Uploading .pio\\build\\esp32-s3-devkitc-1\\firmware.bin
esptool.py v4.7.0
Serial port COM5
Connecting...
Chip is ESP32-S3 (QFN56) (revision v0.2)
Wrote 297920 bytes (164522 compressed) at 0x00010000 in 3.1 seconds (effective 768.8 kbit/s)...
Hash of data verified.
Hard resetting via RTS pin...
========================= [SUCCESS] Took 18.42 seconds =========================

Summary:
- RAM: 6.1% (used 19984 bytes from 327680 bytes)
- Flash: 22.7% (used 297561 bytes from 1310720 bytes)
- PlatformIO: success.
- Chip: ESP32-S3 (QFN56) (revision v0.2)
- Wrote 297920 bytes (164522 compressed) at 0x00010000
- Flash verified.`;

const WOKWI_OUTPUT = `Wokwi CLI v0.14.2 (3b6a8c1)
Connected to Wokwi Simulation API 1.0.0-20240915-g5ce8c5a2
Starting simulation...
ESP-ROM:esp32s3-20210327
Plant waterer 0.4 starting
Soil 38 %, below 40 %: pump on
temp:23.8,hum:41.0
Soil 44 %: pump off
Expected text found: "pump off"
TEST PASSED.`;

function mqttMessages(end: number): MqttMessage[] {
  const list: MqttMessage[] = [];
  for (let i = 0; i < 24; i++) {
    const at = end - (24 - i) * 5000;
    const temp = 23.2 + 1.2 * Math.sin(i / 4);
    const soil = 36 + i * 0.5 + 3 * Math.sin(i / 3);
    list.push({ at, topic: 'garden/bed1/temperature', payload: temp.toFixed(2), retained: false, sent: false, values: [{ key: 'temperature', value: Number(temp.toFixed(2)) }] });
    list.push({ at: at + 200, topic: 'garden/bed1/soil', payload: `{"moisture":${soil.toFixed(1)}}`, retained: false, sent: false, values: [{ key: 'moisture', value: Number(soil.toFixed(1)) }] });
  }
  list.push({ at: end - 1500, topic: 'garden/bed1/pump/set', payload: 'on', retained: false, sent: true, values: [] });
  list.push({ at: end - 900, topic: 'garden/bed1/pump/state', payload: 'on', retained: false, sent: false, values: [] });
  return list;
}

export const hardwareHistory: Script = async (c) => {
  const now = Date.now();
  c.user('Flash the plant waterer to my ESP32 and check that it really waters: the LED should light while the pump runs.');
  await c.tool('simulator', { action: 'start', simulator: 'wokwi', path: 'firmware', expect_text: 'pump off', screenshot_part: 'esp' }, { kind: 'simulator', simulator: 'wokwi', state: 'exited', title: 'firmware', output: WOKWI_OUTPUT, screenshot: WOKWI_SHOT, process_id: 31244, exit_code: 0 }, 900);
  await c.tool('serial', { action: 'list' }, { kind: 'text', text: 'COM5 USB 303A:1001, ESP32-S3 or ESP32-C3 (built-in USB)\nCOM3 USB 2341:0043, Arduino Uno\nCOM7 (unknown)' }, 200);
  await c.tool('firmware', { action: 'upload', toolchain: 'platformio', env: 'esp32-s3-devkitc-1', port: 'COM5' }, out(PIO_UPLOAD), 1_200);
  await c.tool('serial', { action: 'open', port: 'COM5', baud: 115200 }, { kind: 'serial', port: 'COM5', baud: 115200, lines: boardHistory(now - 60_000).slice(0, 40), note: 'Opened COM5 (ESP32-S3 or ESP32-C3 (built-in USB)) at 115200 baud.' }, 700);
  await c.tool('camera', { action: 'capture', camera: 0, count: 3, interval_ms: 1500 }, { kind: 'capture', camera: 'HP 4K Webcam', shots: CAMERA_SHOTS.map((path, i) => ({ path, width: 1600, height: 1200, at: now - 50_000 + i * 1500 })) }, 900);
  await c.tool('mqtt', { action: 'read', listen_ms: 2000 }, { kind: 'mqtt', broker: '192.168.1.10:1883', messages: mqttMessages(now - 20_000), topics: ['garden/bed1/pump/state', 'garden/bed1/soil', 'garden/bed1/temperature'], note: null }, 600);
  await c.say('Flashed and checked. Wokwi passed first (the pump stops at 44 % moisture), then the real board: the LED is on in the first and third pictures while the pump runs, and off in between. The soil moisture climbs from 36 % to 48 % on MQTT, so it really waters.');
  await c.finish();
};

/** `?hwask`: the agent wants to switch the pump on and waits for the user's answer. */
export const hardwareLive: Script = async (c) => {
  c.user('Water bed 2 for ten seconds.');
  await c.tool('mqtt', { action: 'publish', topic: 'garden/bed2/pump/set', payload: 'on' }, { kind: 'mqtt', broker: '192.168.1.10:1883', messages: [{ at: Date.now(), topic: 'garden/bed2/pump/set', payload: 'on', retained: false, sent: true, values: [] }], topics: ['garden/bed1/pump/state', 'garden/bed1/soil', 'garden/bed1/temperature'], note: null }, 600);
  await c.say('The pump of bed 2 is on; it switches itself off after ten seconds.');
  await c.finish();
};
