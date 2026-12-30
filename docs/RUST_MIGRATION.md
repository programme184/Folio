# Native server migration

The installed service and signed update bridge still require the legacy
distribution. Keep the native Windows preview isolated from production state.

## Reproduce the API inventory

From the server Rust workspace, build the standalone binary with
`cargo build --locked -p agentsdock-server --features interactive-shares,team-member`.
Omit the feature flags to check the default build. From the repository root
run `node scripts/check-rust-routes.mjs <path-to-agentsd> --exercise`.
The probe starts its own loopback listener, uses disposable state, and checks
the versioned route contract. A nonzero exit is expected while any methods
or readiness checks are missing.

| Windows probe, contract v28 | Registered methods | Missing | Health |
| --- | ---: | ---: | ---: |
| Default | 212 / 268 | 31 sharing, 25 Team | 503 |
| Interactive sharing and Team member | 262 / 268 | 6 Team host | 503 |

Both builds exercised session creation, ordering, authorization, live event
delivery and replay. OPTIONS results only measure routing. Desktop preview
uses separate, loopback-only capability checks.

The six remaining operations configure a secure peer listener, initiate and
approve pairing, produce a Hub bootstrap proof, and enable or disable a host.
The standalone service needs a live implementation of the host runtime
with a managed lease and verified ingress. Registering an inert host would
give misleading probe results.

## Share checks

Set `FOLIO_TEST_CODEX` to the absolute path of the Codex executable and run
`node scripts/check-rust-routes.mjs <path-to-agentsd> --exercise --exercise-shares`
with the optional modules enabled. This uses a temporary Codex home and a
synthetic event journal. It does not send prompts. Check the two exercised
flags separately from the overall exit status, which also reflects missing
routes and service readiness.

The Windows probe checks preview consistency, hidden message filtering,
input validation, read-only rendering, interactive redemption and revocation.
A separate isolated Electron guest run checked that the open conversation
clears after revocation. Guest submission, uploads and live provider
parity still need independent validation.

## Windows staging

`FOLIO_NATIVE_WINDOWS=1` selects the native local payload in the Windows
staging script. The script stages from the committed tree. It builds agentsd
with both optional modules and keeps the existing SSH installer archive.
The desktop uses a separate native state directory. The preview requires
an absolute Codex executable in the preview configuration or codex.exe
on PATH. The default staging path is unchanged. Packaging and installer
takeover have not been validated.

## Cutover checks

- [x] Compile the default and optional Windows binaries and exercise sessions.
- [x] Open a multi-page workspace PDF through isolated Electron and Rust.
- [ ] Exercise live Team host operations with paired disposable clients.
- [x] Verify read-only access, interactive redemption and revocation on loopback.
- [ ] Exercise guest submissions, attachments and provider controls.
- [ ] Compare each provider's live and restored timelines with its native client,
      including interruption, queue handling and exposed thinking.
- [ ] Exercise history, credential and settings migration against disposable
      copies of supported installations on Windows and Linux.
- [ ] Validate signed update takeover, offline failure, rollback and retry.
- [ ] Switch the default distribution, then remove obsolete Python runtime
      files, adapters and packaging inputs after their consumers are migrated.
