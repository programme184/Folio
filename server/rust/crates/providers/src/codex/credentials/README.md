# Native credential selection

This read-only adapter understands the maintained `codex-provider/settings.json`,
`credential-<revision>.json` and hashed thread-binding records. It shares the
fork ledger's private descriptor-rooted directory, dual process ownership,
quarantine and writer serialization. It never discovers credentials, makes a
network request, alters settings, or starts an SDK.

`store` selects current/archived generations, validates connection epochs and
requires verified exact endpoint/key identity when restoring a revoked revision.
`selection` validates the chosen source and credential, verifies canonical or
legacy model-dependent hashes and exposes a secret-free projection. `endpoint`
retains the maintained ASCII/urllib normalization rather than browser URL
rewriting. IPvFuture marker case follows maintained Python 3.13 behavior;
older writers already lowercased saved authority strings. No file is rewritten
while reading and binding verification uses the same canonical fingerprint.
`configuration` supplies explicit native overrides, ephemeral custom
login storage, case-insensitive secret/proxy isolation and registered secret
redaction. Key-bearing selections are not serializable; Debug is redacted.

Pinned bindings never switch to the current revision. An old binding without a
revision can only use current verified selection for its matching historical
endpoint/hash, following the maintained legacy contract; it cannot prove an
unrecorded original key. Missing explicit recovery bindings and conflicting
binding/revision records fail closed. Normal-account selection does not consume
damaged optional custom settings. Public projections never include the key.

The execution resolver invokes selection only after committed ownership checks,
then owns its SDK process through retirement and local acknowledgement. Caller
cancellation does not abandon an admitted effect. The standalone diagnostic
server does not silently discover/start Codex: full SDK configuration and public
API/lifecycle assembly still need migration.

Provider settings writes/retention/reset, catalog/model capability observations,
shared runtime legacy-alias admission, live reconfiguration/revocation barriers,
full permission/goal admission, UI and supported-install upgrades remain pending.
Existing Python host behavior remains the supported path. These components and
two loopback-model CLI checks do not accept full Codex/Claude content parity or
claim whole-service performance improvement.
