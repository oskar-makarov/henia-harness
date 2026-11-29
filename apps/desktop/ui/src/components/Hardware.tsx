// Hardware in the UI: the Serial tab (a live serial monitor with a plotter, a send box and
// "Stop all"), and the feed cards of the hardware tools: a serial exchange, camera shots,
// MQTT messages and a simulator run.
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { HardwareStatus } from '@protocol/HardwareStatus';
import type { LineEnding } from '@protocol/LineEnding';
import type { MqttMessage } from '@protocol/MqttMessage';
import type { PlotValue } from '@protocol/PlotValue';
import type { SerialLine } from '@protocol/SerialLine';
import type { SerialPortInfo } from '@protocol/SerialPortInfo';
import type { ToolResult } from '../protocol/types';
import { useApp } from '../state/store';
import { remoteClient, transport } from '../transport';
import { fmtSeconds, t } from '../i18n';
import { cx } from '../lib/format';
import { Picture, Viewer, type Shot } from './Widgets';
import { CopyButton, Icon, IconButton } from './ui';
import '../styles/hardware.css';

const BAUDS = [9600, 19200, 38400, 57600, 74880, 115200, 230400, 250000, 460800, 921600];
const ENDINGS: LineEnding[] = ['lf', 'cr_lf', 'cr', 'none'];
/** Lines the monitor shows at most; the core keeps more. */
const SHOWN = 2000;
/** Points per series in a chart. */
const POINTS = 300;
const SERIES = 6;

type Point = { at: number; v: number };
type Series = { key: string; points: Point[] };

/** The numbers of lines or messages as series, the newest `POINTS` of each. */
function seriesOf(items: { at: number; values: PlotValue[] }[], prefix?: (i: number) => string): Series[] {
  const map = new Map<string, Point[]>();
  items.forEach((item, i) => {
    for (const v of item.values) {
      const key = prefix ? `${prefix(i)}${v.key}` : v.key;
      if (!map.has(key) && map.size >= SERIES) continue;
      const list = map.get(key) ?? [];
      list.push({ at: item.at, v: v.value });
      if (list.length > POINTS) list.shift();
      map.set(key, list);
    }
  });
  return [...map.entries()].map(([key, points]) => ({ key, points }));
}

const fmtValue = (v: number) => (Math.abs(v) >= 1000 || Number.isInteger(v) ? String(Math.round(v * 100) / 100) : v.toPrecision(4).replace(/\.?0+$/, ''));

/** A small line chart: one line per series over time, the last value of each in the legend. */
export function Plot({ series, height = 120, label }: { series: Series[]; height?: number; label: string }) {
  const all = series.flatMap((s) => s.points);
  if (all.length < 2) return null;
  const w = 600;
  const h = height;
  const t0 = Math.min(...all.map((p) => p.at));
  const t1 = Math.max(...all.map((p) => p.at));
  let lo = Math.min(...all.map((p) => p.v));
  let hi = Math.max(...all.map((p) => p.v));
  if (hi === lo) {
    hi += 1;
    lo -= 1;
  }
  const pad = (hi - lo) * 0.08;
  lo -= pad;
  hi += pad;
  const x = (at: number) => (t1 === t0 ? w / 2 : ((at - t0) / (t1 - t0)) * w);
  const y = (v: number) => h - ((v - lo) / (hi - lo)) * h;
  return (
    <figure className="plot" aria-label={label}>
      <div className="plot-box">
        <svg viewBox={`0 0 ${w} ${h}`} preserveAspectRatio="none" role="img" aria-label={label}>
          <line className="plot-grid" x1="0" x2={w} y1={h / 2} y2={h / 2} />
          {series.map((s, i) => (
            <polyline key={s.key} className={`plot-l s${i % SERIES}`} points={s.points.map((p) => `${x(p.at).toFixed(1)},${y(p.v).toFixed(1)}`).join(' ')} vectorEffect="non-scaling-stroke" />
          ))}
        </svg>
        <span className="plot-y hi num">{fmtValue(hi - pad)}</span>
        <span className="plot-y lo num">{fmtValue(lo + pad)}</span>
      </div>
      <figcaption className="plot-legend">
        {series.map((s, i) => (
          <span key={s.key} className="plot-key">
            <i className={`plot-dot s${i % SERIES}`} />
            <span className="trunc">{s.key}</span>
            <b className="num">{fmtValue(s.points[s.points.length - 1].v)}</b>
          </span>
        ))}
      </figcaption>
    </figure>
  );
}

/** One line of a port, as text or hex, with its time and direction. */
function Line({ line, hex }: { line: SerialLine; hex: boolean }) {
  const sent = line.dir === 'tx';
  return (
    <div className={cx('sl', sent && 'tx')}>
      <span className="sl-t num">{fmtSeconds(line.at)}</span>
      <span className="sl-d" aria-label={sent ? t('serial.sent') : t('serial.received')}>{sent ? '>' : ''}</span>
      <span className="sl-x">{hex ? line.hex : line.text}</span>
    </div>
  );
}

/** `bed1/` of `garden/bed1/soil`: what tells the series of two places apart. */
const topicPrefix = (topic: string) => {
  const parts = topic.split('/');
  return parts.length > 1 ? `${parts[parts.length - 2]}/` : '';
};

const portLabel = (p: SerialPortInfo) => (p.board ? `${p.name} · ${p.board}` : p.product ? `${p.name} · ${p.product}` : p.name);

/** The Serial tab: what a board prints, live, for the user and the agent alike. */
export function SerialPane() {
  const fail = useApp((s) => s.fail);
  const [ports, setPorts] = useState<SerialPortInfo[] | null>(null);
  const [hardware, setHardware] = useState<HardwareStatus | null>(null);
  const [picked, setPort] = useState<string>('');
  const [chosenBaud, setBaud] = useState(115200);
  // The lines shown, and the port they are of: another port starts empty.
  const [shownLog, setLog] = useState<{ port: string; lines: SerialLine[] }>({ port: '', lines: [] });
  const [paused, setPaused] = useState(false);
  const [hex, setHex] = useState(false);
  const [plot, setPlot] = useState(true);
  const [text, setText] = useState('');
  const [ending, setEnding] = useState<LineEnding>('lf');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // MQTT telemetry as it comes, for the live chart.
  const [telemetry, setTelemetry] = useState<MqttMessage[]>([]);
  const log = useRef<HTMLDivElement>(null);
  const stick = useRef(true);
  const pausedRef = useRef(paused);
  useEffect(() => {
    pausedRef.current = paused;
  }, [paused]);

  // The port to show: the one picked, else the first open one, else the first in the list.
  const port = picked || hardware?.ports[0]?.port || ports?.[0]?.name || '';
  const open = hardware?.ports.find((p) => p.port === port) ?? null;
  const baud = open ? open.baud : chosenBaud;
  const lines = useMemo(() => (shownLog.port === port ? shownLog.lines : []), [shownLog, port]);
  const setLines = useCallback((next: SerialLine[]) => setLog({ port, lines: next.slice(-SHOWN) }), [port]);
  const loadPorts = useCallback(() => {
    transport.request({ type: 'ListSerialPorts' }).then(
      (r) => {
        setPorts(r.ports);
        setError(null);
      },
      (e: unknown) => {
        setPorts([]);
        setError(e instanceof Error ? e.message : String(e));
      },
    );
  }, []);
  useEffect(() => {
    loadPorts();
    transport.request({ type: 'GetHardware' }).then((r) => setHardware(r.hardware), () => undefined);
    return transport.subscribe((_, e) => {
      if (e.type === 'HardwareUpdated') setHardware(e.hardware);
      if (e.type === 'MqttData') setTelemetry((old) => [...old, ...e.messages].slice(-POINTS * 2));
    });
  }, [loadPorts]);
  useEffect(() => {
    if (!port) return;
    transport.request({ type: 'SerialHistory', port }).then((r) => setLines(r.lines), () => undefined);
    return transport.subscribe((_, e) => {
      if (e.type === 'SerialData' && e.port === port && !pausedRef.current) {
        setLog((old) => ({ port, lines: [...(old.port === port ? old.lines : []), ...e.lines].slice(-SHOWN) }));
      }
    });
  }, [port, setLines]);
  // Back from a pause: what came meanwhile.
  useEffect(() => {
    if (!paused && port) transport.request({ type: 'SerialHistory', port }).then((r) => setLines(r.lines), () => undefined);
  }, [paused, port, setLines]);
  useEffect(() => {
    const el = log.current;
    if (el && stick.current) el.scrollTop = el.scrollHeight;
  }, [lines, hex]);

  const series = useMemo(() => seriesOf(lines.filter((l) => l.dir === 'rx')), [lines]);
  const linked = (hardware?.mqtt.length ?? 0) > 0;
  const telemetrySeries = useMemo(() => (linked ? seriesOf(telemetry, (i) => topicPrefix(telemetry[i].topic)) : []), [telemetry, linked]);
  const run = async (fn: () => Promise<unknown>) => {
    setBusy(true);
    try {
      await fn();
    } catch (error) {
      fail(error);
    }
    setBusy(false);
  };
  const toggle = () =>
    run(async () => {
      const r = open ? await transport.request({ type: 'CloseSerial', port }) : await transport.request({ type: 'OpenSerial', port, baud });
      setHardware(r.hardware);
      loadPorts();
    });
  const send = () => {
    if (!text.trim() && ending === 'none') return;
    void run(async () => {
      await transport.request({ type: 'WriteSerial', port, text, ending, hex: false });
      setText('');
    });
  };
  const stopAll = () => run(async () => setHardware((await transport.request({ type: 'StopAllHardware' })).hardware));
  const running = (hardware?.ports.length ?? 0) + (hardware?.simulators.length ?? 0) + (hardware?.mqtt.length ?? 0);
  const agentPort = open && open.session_id !== null && open.session_id !== undefined;

  return (
    <div className="ser">
      <div className="ser-bar">
        <select className="input ser-port" aria-label={t('serial.port')} value={port} onChange={(e) => setPort(e.target.value)} disabled={!ports?.length}>
          {!ports?.length && <option value="">{t('serial.noPorts')}</option>}
          {ports?.map((p) => (
            <option key={p.name} value={p.name}>{portLabel(p)}</option>
          ))}
        </select>
        <select className="input ser-baud num" aria-label={t('serial.baud')} value={baud} onChange={(e) => setBaud(Number(e.target.value))} disabled={!!open}>
          {BAUDS.map((b) => (
            <option key={b} value={b}>{b}</option>
          ))}
        </select>
        <button type="button" className={cx('btn btn-sm', open ? 'btn-secondary' : 'btn-primary')} disabled={!port || busy || !!agentPort || remoteClient} data-tip={remoteClient ? t('serial.atComputer') : undefined} onClick={() => void toggle()}>
          <Icon name={open ? 'stop' : 'play'} size="sm" />{open ? t('serial.close') : t('serial.open')}
        </button>
        <IconButton small label={t('serial.refresh')} icon="refresh" onClick={loadPorts} />
      </div>
      <div className="ser-tools">
        {open ? (
          <span className={cx('badge sq ser-state', agentPort ? 'wait' : 'ok')} data-tip={agentPort ? t('serial.byAgent', { baud: open.baud }) : undefined}>
            <i className="dot" /><span className="trunc">{agentPort ? t('serial.byAgent', { baud: open.baud }) : t('serial.openAt', { baud: open.baud })}</span>
          </span>
        ) : (
          <span className="xs t3 trunc">{port ? t('serial.closed') : t('serial.pick')}</span>
        )}
        <span className="grow" />
        <IconButton small label={paused ? t('serial.resume') : t('serial.pause')} icon={paused ? 'play' : 'pause'} pressed={paused} onClick={() => setPaused(!paused)} />
        <IconButton small label={t('serial.hex')} icon="code" pressed={hex} onClick={() => setHex(!hex)} />
        <IconButton small label={t('serial.plot')} icon="chart" pressed={plot} onClick={() => setPlot(!plot)} />
        <IconButton small label={t('serial.clear')} icon="trash" onClick={() => setLines([])} />
        <button type="button" className="btn btn-sm btn-ghost ser-stop" disabled={!running || busy} aria-label={t('serial.stopAll')} data-tip={t('serial.stopAllNote')} onClick={() => void stopAll()}>
          <Icon name="square" size="sm" /><span className="ser-stop-l">{t('serial.stopAll')}</span>
        </button>
      </div>
      {(hardware?.simulators.length || hardware?.mqtt.length) ? (
        <div className="ser-runs">
          {hardware.simulators.map((s) => (
            <span key={s.process_id} className="chip trunc"><Icon name="cpu" size="sm" />{t('serial.simRunning', { name: s.title })}</span>
          ))}
          {hardware.mqtt.map((m) => (
            <span key={m.session_id} className="chip trunc"><Icon name="plug" size="sm" />{t('serial.mqttLink', { broker: m.broker })}</span>
          ))}
        </div>
      ) : null}
      {plot && telemetrySeries.length > 0 && <Plot series={telemetrySeries} height={84} label={t('mqtt.chart')} />}
      {plot && series.length > 0 && <Plot series={series} label={t('serial.plot')} />}
      <div
        ref={log}
        className="ser-log scroll mono"
        role="log"
        aria-label={t('serial.output')}
        onScroll={(e) => {
          const el = e.currentTarget;
          stick.current = el.scrollHeight - el.scrollTop - el.clientHeight < 24;
        }}
      >
        {lines.length === 0 ? (
          <p className="ser-empty">{error ?? (!ports?.length ? t('serial.noPortsNote') : open ? t('serial.waiting') : t('serial.openNote'))}</p>
        ) : (
          lines.map((l, i) => <Line key={`${l.at}-${i}`} line={l} hex={hex} />)
        )}
      </div>
      <form
        className="ser-send"
        onSubmit={(e) => {
          e.preventDefault();
          send();
        }}
      >
        <input className="input mono grow" aria-label={t('serial.message')} placeholder={remoteClient ? t('serial.atComputer') : open ? t('serial.messageHint') : t('serial.openFirst')} value={text} disabled={!open || remoteClient} onChange={(e) => setText(e.target.value)} />
        <select className="input ser-end" aria-label={t('serial.ending')} value={ending} onChange={(e) => setEnding(e.target.value as LineEnding)} disabled={!open || remoteClient}>
          {ENDINGS.map((x) => (
            <option key={x} value={x}>{t(`serial.ending.${x}`)}</option>
          ))}
        </select>
        <button type="submit" className="btn btn-sm btn-secondary" disabled={!open || busy || remoteClient}>{t('serial.send')}</button>
      </form>
    </div>
  );
}

// ---------- Feed cards ----------

/** What the agent read from or sent to a port: the last lines, and a chart of the numbers. */
export function SerialCard({ r }: { r: Extract<ToolResult, { kind: 'serial' }> }) {
  const setPanel = useApp((s) => s.setPanel);
  const series = useMemo(() => seriesOf(r.lines.filter((l) => l.dir === 'rx')), [r.lines]);
  const shown = r.lines.slice(-14);
  return (
    <div className="widget nest hw">
      {series.length > 0 && <Plot series={series} height={84} label={t('serial.plot')} />}
      {shown.length > 0 ? (
        <div className="ser-log mini mono">{shown.map((l, i) => <Line key={`${l.at}-${i}`} line={l} hex={false} />)}</div>
      ) : (
        <p className="ser-empty">{t('serial.nothingNew')}</p>
      )}
      <div className="widget-f">
        <Icon name="plug" size="sm" />
        <span className="xs t2 trunc">{t('serial.portAt', { port: r.port, baud: r.baud })}</span>
        <span className="grow" />
        <button type="button" className="btn btn-ghost btn-sm" onClick={() => setPanel(true, 'serial')}>{t('serial.openTab')}</button>
      </div>
    </div>
  );
}

/** The camera's shots: a strip of pictures that open full screen. */
export function CaptureCard({ r }: { r: Extract<ToolResult, { kind: 'capture' }> }) {
  const [open, setOpen] = useState<number | null>(null);
  const first = r.shots[0];
  if (!first) return null;
  const shots: Shot[] = r.shots.map((s, i) => ({ path: s.path, caption: `${r.camera} · ${fmtSeconds(s.at)}${r.shots.length > 1 ? ` · ${i + 1}/${r.shots.length}` : ''}`, width: s.width, height: s.height }));
  return (
    <div className="widget nest hw">
      <div className={cx('cap-grid', r.shots.length === 1 && 'one')}>
        {r.shots.map((s, i) => (
          <button key={s.path} type="button" className="img-cell" aria-label={t('widget.open', { at: i + 1 })} onClick={() => setOpen(i)}>
            <Picture path={s.path} alt={shots[i].caption} />
          </button>
        ))}
      </div>
      <div className="widget-f">
        <Icon name="camera" size="sm" />
        <span className="xs t2 trunc">{r.camera}</span>
        <span className="grow" />
        <span className="xs t3 num">{t('tool.imageSize', { width: first.width, height: first.height })}</span>
        <CopyButton text={r.shots.map((s) => s.path).join('\n')} label={t('widget.copyPaths')} />
      </div>
      {open !== null && <Viewer shots={shots} at={open} onClose={() => setOpen(null)} />}
    </div>
  );
}

/** MQTT messages: the newest ones, and a chart of the numbers by topic. */
export function MqttCard({ r }: { r: Extract<ToolResult, { kind: 'mqtt' }> }) {
  const series = useMemo(() => {
    const got = r.messages.filter((m) => !m.sent);
    return seriesOf(got, (i) => topicPrefix(got[i].topic));
  }, [r.messages]);
  const shown: MqttMessage[] = r.messages.slice(-10);
  return (
    <div className="widget nest hw">
      {series.length > 0 && <Plot series={series} height={84} label={t('mqtt.chart')} />}
      {shown.length > 0 ? (
        <ul className="mq-list">
          {shown.map((m, i) => (
            <li key={`${m.at}-${i}`} className={cx('mqtt-row', m.sent && 'tx')}>
              <span className="sl-t num">{fmtSeconds(m.at)}</span>
              <span className={cx('badge sq', m.sent ? 'wait' : '')}>{m.sent ? t('mqtt.sent') : m.retained ? t('mqtt.retained') : t('mqtt.got')}</span>
              <span className="mq-topic mono trunc" data-tip={m.topic}>{m.topic}</span>
              <span className="mq-pay mono trunc" data-tip={m.payload}>{m.payload}</span>
            </li>
          ))}
        </ul>
      ) : (
        <p className="ser-empty">{t('mqtt.none')}</p>
      )}
      <div className="widget-f">
        <Icon name="plug" size="sm" />
        <span className="xs t2 trunc">{r.broker}</span>
        <span className="grow" />
        <span className="xs t3">{t('mqtt.topics', { count: r.topics.length })}</span>
      </div>
    </div>
  );
}

const SIM_NAMES = { wokwi: 'Wokwi', qemu: 'QEMU', renode: 'Renode' } as const;

/** A simulator run: how it ended, the circuit's shot, the serial output. */
export function SimulatorCard({ r }: { r: Extract<ToolResult, { kind: 'simulator' }> }) {
  const [open, setOpen] = useState(false);
  const tail = r.output.split('\n').slice(-16).join('\n');
  const badge = r.state === 'running' ? 'wait' : r.state === 'failed' ? 'bad' : r.state === 'stopped' ? '' : 'ok';
  const shot: Shot | null = r.screenshot ? { path: r.screenshot, caption: `${SIM_NAMES[r.simulator]} · ${r.title}`, width: 0, height: 0 } : null;
  return (
    <div className="widget nest hw">
      <div className={cx('sim-b', shot && 'with-shot')}>
        {shot && (
          <button type="button" className="shot-pic sim-pic" aria-label={t('widget.openShot')} onClick={() => setOpen(true)}>
            <Picture path={shot.path} alt={shot.caption} />
          </button>
        )}
        <pre className="scroll sim-out">{tail || t('sim.noOutput')}</pre>
      </div>
      <div className="widget-f">
        <Icon name="cpu" size="sm" />
        <span className="xs t2 trunc">{`${SIM_NAMES[r.simulator]} · ${r.title}`}</span>
        <span className="grow" />
        <span className={cx('badge sq', badge)}>{t(`sim.${r.state}`)}</span>
        {r.process_id !== null && r.process_id !== undefined && <span className="xs t3 num">{t('sim.process', { pid: String(r.process_id) })}</span>}
        {r.exit_code !== null && r.exit_code !== undefined && <span className="xs t3 num">{t('tool.exit', { code: String(r.exit_code) })}</span>}
        <CopyButton text={r.output} label={t('tool.copyOutput')} />
      </div>
      {open && shot && <Viewer shots={[shot]} at={0} onClose={() => setOpen(false)} />}
    </div>
  );
}
