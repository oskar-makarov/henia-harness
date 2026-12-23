# Henia

Henia is a free, open source desktop harness for AI coding agents. It runs on Windows,
Linux and macOS and works with any model behind an OpenAI-compatible API, or with an agent
CLI you already have installed, such as Claude Code, Codex or Gemini CLI.

Website and downloads: **[henia.tech](https://henia.tech)**

![A session asks before a command outside the allowed list](docs/screenshots/session-approval.png)

## Why Henia

- **Nothing hidden in the prompt.** The system message sent to the model is always visible
  and editable. Henia adds no content rules of its own: only tool definitions and a short,
  neutral description of how to work.
- **Any provider.** Venice, OpenRouter, OpenAI, Anthropic or any OpenAI-compatible address,
  with the full model list, tool support, context size and price of each model.
- **Or your own agent.** Run Claude Code, Codex or Gemini CLI inside Henia over the
  [Agent Client Protocol](https://agentclientprotocol.com).
- **You stay in control.** Commands outside the allowed list wait for your approval. Agents
  can work in isolated copies of a project, and parallel attempts can be compared before
  one is applied.
- **Built in tools.** A browser the agent can drive (and you can take over), a terminal,
  MCP connectors, image generation, local dictation and long-term memory.
- **Your data stays yours.** Sessions, settings and keys live on your computer. A portable
  mode keeps everything in one folder next to the app.
- **On your phone too.** Follow and answer a session from a phone over the local network.

| | |
|---|---|
| ![First run](docs/screenshots/first-run.png) | ![Choosing models](docs/screenshots/models.png) |
| First run: agents, providers, defaults, import, project | Models of a provider, with tool support, context and price |
| ![Connectors](docs/screenshots/connectors.png) | ![The Browser tab](docs/screenshots/browser.png) |
| MCP connectors with their state, sign-in and errors | The agent's browser, live, with a way to take over |
| ![Generated images in the feed](docs/screenshots/images.png) | ![Usage by day](docs/screenshots/usage.png) |
| Generated images as a grid, full screen on click | Spend by day, engine, model and purpose |

## Install

Download the latest build from [henia.tech](https://henia.tech). Henia updates itself: a new
version downloads in the background, is checked against the release signing key, and waits
until you restart.

- **Windows**: the installer (per user, no administrator rights) or the portable build. For
  portable mode, put the exe in a folder of its own with an empty `data` folder next to it.
  Until the builds carry a code signing certificate with a reputation, SmartScreen may say
  "Windows protected your PC" on the first start: click **More info**, then **Run anyway**.
- **Linux**: the AppImage. Make it executable (`chmod +x Henia_*.AppImage`) and run it.
  It needs FUSE (`libfuse2` on Ubuntu 22.04 and later).
- **macOS** (Apple silicon and Intel): the disk image; drag Henia to Applications. The
  builds are signed ad hoc, not by Apple, and not notarized (there is no Apple Developer
  account), so after the first start attempt open System Settings, Privacy & Security, and
  click **Open Anyway**. They are built on GitHub and have not been tested by us on a real
  Mac: please report what does not work.

## Build from source

You need a stable Rust toolchain, Node.js 20 or later, CMake and libclang (local dictation
builds whisper.cpp from source), plus the
[Tauri prerequisites](https://tauri.app/start/prerequisites/) for your system. On Windows,
if libclang is not found, point `LIBCLANG_PATH` at the folder that holds `libclang.dll`, for
example the one installed by `pip install libclang`.

```
cd apps/desktop/ui
npm ci
npm run desktop          # run the app in development mode
npm run desktop:build    # build the installers into target/release/bundle
```

The core alone:

```
cargo build --workspace
cargo test --workspace
cargo run -p henia-core -- serve
```

`serve` listens on `127.0.0.1` on a free port and prints the port and an access token as one
JSON line. Clients connect to `ws://127.0.0.1:<port>/ws?token=<token>`.

## Repository layout

- `crates/henia-core`: agent loop, tools, permissions, SQLite storage, the local WebSocket
  server and the `henia-core` binary.
- `crates/henia-protocol`: messages between a client and the core, with TypeScript bindings
  in `crates/henia-protocol/bindings/` (`cargo test -p henia-protocol` regenerates them).
- `crates/henia-provider`: streaming client for OpenAI-compatible chat APIs.
- `crates/henia-eyes`: the agent's eyes on running apps, one driver interface over web,
  Android, iOS, desktop and Flutter apps.
- `apps/desktop/src-tauri`: the desktop shell.
- `apps/desktop/ui`: the interface (React). `npm run shots` renders every screen with demo
  data in both themes.
- `design/`: design tokens and the design system page.

## Making your own build

Fork it and change whatever you like. If you publish your build, please:

- give it a different name and icon: "Henia" and its logo identify the official builds
  (the license does not grant use of the name);
- change `identifier` in `apps/desktop/src-tauri/tauri.conf.json`, so it does not share data
  with Henia on the same computer;
- generate your own updater key (`npx tauri signer generate`) and replace `plugins.updater`
  (`pubkey` and `endpoints`) in the same file, or remove the updater. Otherwise your users
  would be offered official Henia updates over your build.

## Contributing

Bug reports and ideas are welcome in [Issues](../../issues). See
[CONTRIBUTING.md](CONTRIBUTING.md) for how changes are accepted, and
[SECURITY.md](SECURITY.md) for reporting a vulnerability.

## License

[Apache License 2.0](LICENSE). See [NOTICE](NOTICE).
