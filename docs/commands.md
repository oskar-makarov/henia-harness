# Commands: palette and slash

The palette (Ctrl+K, Cmd+K on macOS) and the slash list in the composer read one
registry: `apps/desktop/ui/src/lib/commands.ts`. A feature adds its commands next to
its own code; nothing else has to change.

```ts
import { register } from '../lib/commands';

register({
  id: 'session.rewind',
  title: () => t('cmd.rewind'),       // read when shown, so it follows the language
  group: 'actions',                   // actions, sessions, projects, skills, mcp or your own
  icon: 'undo',
  slash: 'rewind',                    // the composer offers /rewind
  slashArgs: () => t('cmd.rewindArg'),// shown after the word, e.g. <checkpoint>
  when: () => useApp.getState().view === 'session', // hidden when false
  children: async () => [...],        // optional: a list picked on a second page
  run: async (arg) => { ... },        // arg: the text after /rewind, empty from the palette
});
```

- `register` returns a function that removes the command.
- `registerSource(name, () => AppCommand[] | Promise<AppCommand[]>)` adds a list read
  each time the palette or the slash list opens (sessions, projects, skills, MCP tools).
- A command with `children` and no argument opens its list in the palette: `/model`
  lists the models, `/model gpt` picks the first one that matches.
- Built in: /new, /clear, /model, /engine, /theme, /skills, /export, /compact (shown once
  the core has `CompactSession`), every enabled skill as `/<skill-name>`.
- Project (lib/projectCommands.ts): /scope `<files> [lines] | off` sets the task scope of the
  session (no argument opens the form), /style picks the response style, /card, /rules and
  /hooks open those settings; the palette also has Project knowledge and Response styles.
