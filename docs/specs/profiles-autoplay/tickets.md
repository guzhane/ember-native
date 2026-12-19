# Profiles + autoplay — tickets

Spec: `docs/specs/profiles-autoplay/spec.md`. Models: Haiku (mechanical) / Opus (logic) only.

| # | Wave | Model | Title | Owns | Status |
|---|---|---|---|---|---|
| P1 | 1 | Opus | Data layer: migration v5, per-profile history (both sources), profiles + PIN, next_episode | `crates/ember-data/**`; minimal signature-only call-site updates in `crates/ember-app/**`, `crates/ember-web/**` (pass `ProfileId::DEFAULT`) | done |
| P2 | 2 | Opus | ember-web: profile header/extractor, CORS, profile endpoints, PlayDto next/autoplay, progress/watched changes, sample mode | `crates/ember-web/**` | done |
| P3 | 2 | Opus | ember-ui: picker, PIN pad, Up-next card + state machine, settings Profile submenu, new Routes/Commands | `crates/ember-ui/**` | done |
| P4 | 3 | Opus | Web client: profiles/pinpad layers, header, settings, Up-next card | `webos/app.js`, `webos/app.css`, `webos/index.html` | done |
| P5 | 3 | Opus | ember-app: active profile, startup gate, command handling, Up-next timing + PlayNext | `crates/ember-app/**` | done |
| P6 | 3 | Haiku | Docs: SPEC.md non-goal → feature, docs/webos.md API section, README features | `SPEC.md`, `docs/webos.md`, `README.md` | done |
