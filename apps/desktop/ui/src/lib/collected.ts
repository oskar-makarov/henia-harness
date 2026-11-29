// What Henia may send, as the screens show it: built from telemetry/schema.json, which the
// core hands over as it is. The UI only groups the events by meaning; every line of text
// comes from the schema, so the list on screen and what is sent cannot drift apart.
import type { Key } from '../i18n';

/** One value of an event or of the envelope, as the schema describes it. */
export interface SchemaProp {
  type: string;
  about: string;
  values?: string[];
  ref?: string;
}

export interface SchemaEvent {
  about: string;
  props: Record<string, SchemaProp>;
}

/** The shape of telemetry/schema.json. */
export interface TelemetrySchema {
  schema: number;
  about: string;
  never: string[];
  /** What the never list covers, in words: usage data, and where a name and an email do go. */
  never_about?: string;
  enums: Record<string, string[]>;
  envelope: Record<string, SchemaProp | Record<string, SchemaProp>>;
  /** How one event looks on the wire. */
  event?: Record<string, SchemaProp>;
  events: Record<string, SchemaEvent>;
  /** A message to support: sent only when the user presses Send. */
  support?: { about: string; fields: Record<string, SchemaProp> };
  /** The summary of past usage: sent once, only when ticked with the yes. */
  summary?: { about: string; fields: Record<string, SchemaProp>; day: Record<string, SchemaProp> };
  types: Record<string, string>;
}

/** A value as the list shows it: name, explanation, and the allowed values when there are few. */
export interface CollectedValue {
  name: string;
  about: string;
  type: string;
  values: string[];
}

export interface CollectedItem {
  /** The event name, `envelope` for what every batch carries, `event` for the shape of each event. */
  name: string;
  about: string;
  values: CollectedValue[];
}

export interface CollectedGroup {
  id: GroupId;
  title: Key;
  items: CollectedItem[];
}

type GroupId = 'batch' | 'app' | 'setup' | 'agents' | 'features' | 'problems' | 'support' | 'past';

/** Which group each event belongs to. A new event in the schema must be added here: a test checks it. */
export const GROUP_OF: Record<string, GroupId> = {
  app_start: 'app',
  app_session: 'app',
  settings_daily: 'app',
  onboarding_step: 'setup',
  onboarding_done: 'setup',
  session_new: 'agents',
  turn_done: 'agents',
  tool_use: 'agents',
  permission: 'agents',
  feature: 'features',
  error: 'problems',
  update: 'problems',
};

const GROUPS: { id: GroupId; title: Key }[] = [
  { id: 'batch', title: 'privacy.group.batch' },
  { id: 'app', title: 'privacy.group.app' },
  { id: 'setup', title: 'privacy.group.setup' },
  { id: 'agents', title: 'privacy.group.agents' },
  { id: 'features', title: 'privacy.group.features' },
  { id: 'problems', title: 'privacy.group.problems' },
  { id: 'support', title: 'privacy.group.support' },
  { id: 'past', title: 'privacy.group.past' },
];

const isProp = (x: SchemaProp | Record<string, SchemaProp>): x is SchemaProp => typeof (x as SchemaProp).type === 'string';

function valueOf(schema: TelemetrySchema, name: string, p: SchemaProp): CollectedValue {
  const values = p.values ?? (p.ref ? (schema.enums[p.ref] ?? []) : []);
  return { name, about: p.about, type: p.type, values };
}

/** The fields of a message to support, as the schema lists them. */
export const supportFields = (schema: TelemetrySchema): CollectedValue[] =>
  Object.entries(schema.support?.fields ?? {}).map(([n, p]) => valueOf(schema, n, p));

/** The summary of past usage: its id and the values of each day as `days.<name>`. */
export const pastFields = (schema: TelemetrySchema): CollectedValue[] => [
  ...Object.entries(schema.summary?.fields ?? {}).filter(([n]) => n !== 'days').map(([n, p]) => valueOf(schema, n, p)),
  ...Object.entries(schema.summary?.day ?? {}).map(([n, p]) => valueOf(schema, `days.${n}`, p)),
];

/** The envelope flattened: `app.version` and the rest, without the list of events itself. */
function envelope(schema: TelemetrySchema): CollectedValue[] {
  return Object.entries(schema.envelope).flatMap(([name, p]) => {
    if (name === 'events') return [];
    if (isProp(p)) return [valueOf(schema, name, p)];
    return Object.entries(p).map(([sub, q]) => valueOf(schema, `${name}.${sub}`, q));
  });
}

/** Every event and value of the schema, grouped by meaning, in the schema's own order. */
export function collectedGroups(schema: TelemetrySchema): CollectedGroup[] {
  const items: Record<GroupId, CollectedItem[]> = { batch: [], app: [], setup: [], agents: [], features: [], problems: [], support: [], past: [] };
  items.batch.push({ name: 'envelope', about: '', values: envelope(schema) });
  const list = schema.envelope.events;
  if (schema.event) items.batch.push({ name: 'event', about: isProp(list) ? list.about : '', values: Object.entries(schema.event).map(([n, p]) => valueOf(schema, n, p)) });
  for (const [name, e] of Object.entries(schema.events)) {
    // An event the grouping does not know yet still shows, last, rather than disappear.
    const group = GROUP_OF[name] ?? 'problems';
    items[group].push({ name, about: e.about, values: Object.entries(e.props).map(([n, p]) => valueOf(schema, n, p)) });
  }
  if (schema.support) items.support.push({ name: 'support', about: schema.support.about, values: supportFields(schema) });
  if (schema.summary) items.past.push({ name: 'past', about: schema.summary.about, values: pastFields(schema) });
  return GROUPS.map((g) => ({ ...g, items: items[g.id] })).filter((g) => g.items.length);
}

/** What is never sent, word for word from the schema. */
export const neverCollected = (schema: TelemetrySchema) => schema.never;

/** The allowed values of one value of one event, for checks against what the UI sends. */
export function allowed(schema: TelemetrySchema, event: string, prop: string): string[] {
  const p = schema.events[event]?.props[prop];
  return p ? valueOf(schema, prop, p).values : [];
}
