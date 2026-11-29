# Contributing to Henia

Thank you for helping. Henia is developed in a separate working repository; this public
repository receives a snapshot with every release. That shapes how contributions work:

- **Bugs and ideas**: open an [issue](../../issues/new/choose). For a bug, include the Henia
  version (Settings, About), your system, what you did and what happened. The diagnostics
  report from Settings, Support helps a lot; check it for anything private before attaching.
- **Pull requests** are welcome for fixes and small improvements. They are not merged here
  directly: an accepted change is carried into the working repository and comes back with
  the next release, with credit to you in the release notes. For anything large, open an
  issue first so we can agree on the approach.
- **Before you send a change**, run the checks for what you touched:

  ```
  cargo fmt --all --check
  cargo clippy --workspace --all-targets -- -D warnings
  cargo test --workspace
  cd apps/desktop/ui && npm run typecheck && npm run lint && npm test
  ```

- **Interface text** lives in `apps/desktop/ui/src/i18n`. A new string goes into `en.ts` and
  every other language file.

By contributing you agree that your contribution is licensed under the Apache License 2.0.
