# Session extension API

The source build records activity locally. Hardware and recording code do not
depend on service access. The supported Rust interface is the in-crate facade
`session::api` (not a separately published Cargo library). The public application includes optional sign-in, read-only account data
and guest community reads. External activity delivery remains separate and
disabled by default.

## Local records and mapping

`CompletedSession::decode(&[u8])` validates the exact local observation.
`window()`, `steps()` and `hardware()` expose read-only evidence. Unknown
identity and gait are represented explicitly. Local optical step estimates
are not physical attestation. The original file bytes are immutable and
used for hashing and reconciliation. Never alter a completed file in place.

`record_mapper::check_observation` checks local arithmetic and reports
missing hardware descriptors. `record_mapper::wire_field_counts` returns
68 required and 3 nullable fields. `record_mapper::map_record` accepts a
complete caller-supplied reference JSON object and a `RecordIdentity`
containing explicit identity strings. The pure mapper checks field types,
identity conflicts, step totals, distance, duration and UTC timestamp/minute
consistency; it omits null optional strings. It does not infer unknown gait,
supply missing hardware settings, look up identity, access configuration,
or contact a service. Non-UTC reference records are rejected. Schema
validity does not prove ownership or permission to deliver.

## Delivery extensions

`OutboxTransport` (also exported as `SessionSink`) has three methods:

- `enabled()`: false prevents claims and external handoff. `LocalOnly`
  is the default.
- `deliver(digest, payload)`: receives the SHA-256 of the exact immutable
  completed bytes, only after the durable claim. Return a unique,
  record-specific receipt only for independently established acceptance.
  A generic success flag, locally manufactured receipt or aggregate counter
  is insufficient. An error or no receipt leaves the record uncertain.
- `reconcile(digest, payload)`: independently resolve an uncertain record.
  This operation is read-only with respect to the destination; never resend.
  Return no receipt until evidence identifies the exact record.

`FitnessJournal::with_transport(activity, adapter)` owns the adapter on
the journal worker. The adapter must implement Send + 'static and must be
bounded so that shutdown and local recording remain responsive. Construction
is lazy. Explicit `recover()` opens existing state and recovers orphan
completed records. The ordinary source build uses `LocalOnly`. The transport
implementer is responsible for destination-specific authorization, continuity
of the owner throughout the recorded interval, and protecting sensitive data.
Never use identifiers as credentials or manufacture unknown measurements.

## Durable state machine

```text
Pending -> InFlight -> Accepted
                  \-> Uncertain -> Reconciled
```

The core durably commits InFlight before handing off immutable bytes. A
process interruption converts InFlight to Uncertain on recovery. Uncertain
blocks later claims until independently resolved; no automatic retransmission
occurs. Overlapping intervals, payload mismatches and reused receipts are
rejected. Accepted and Reconciled are terminal. A ledger is local, not an
external service proof. Preserve both the completed records and the ledger.

The in-memory mock transport in `session/outbox.rs` tests inspects the durable
claim before returning a fixture-only receipt. The tests exercise deduplication,
ambiguous outcomes and process-exit recovery without a network. Hardware
classification remains unverified until matched live measurements are obtained.

## Boundary check

Run `scripts/check-public-boundary.sh --self-test` and
`scripts/check-public-boundary.sh` before release. The guard scans tracked and
non-ignored release candidates, including binary data, for activity submission
endpoints, transport modules/code, upload configuration and embedded secrets.
It reports locations without echoing values. It intentionally allows field names, data schemas,
login/UI code, read-only account and community requests, vendor artwork, and
the GitHub release checker. It checks known patterns, not every possible secret or licence issue.
