# Schema compatibility

This is the compatibility contract for the current canonical SQLite store. Canonical source,
version, passage, anchor, and relationship rows are authoritative; FTS5 and checkpoint state are
derived or diagnostic and may be rebuilt.

## Version matrix

|Database state|Open behavior|Data guarantee|Recovery path|
|---|---|---|---|
|No database or empty SQLite file|Create schema version 10 transactionally|Creates canonical tables, consent generations, FTS5/vocabulary projections, extraction metadata, graph bounds/compaction, bookmark import history, triggers, and `schema_meta` marker|Index or import explicitly selected sources|
|Schema version 10 with the expected shape|Open without changing canonical rows|Validate required tables/columns; rebuild derived FTS5 from canonical passages when it may not match them (see below)|Reopen, then re-index approved roots or imports|
|Schema version 9 with the expected shape|Run the reviewed v9→v10 transaction|Preserve all canonical rows; add `source_roots.scope_generation` with a nonnegative zero default|Reopen; revocation and re-selection invalidate older consent generations|
|Schema version 8 with the expected shape|Run the reviewed v8→v10 transaction|Preserve all canonical rows; add graph indexes, envelope checks, compaction table, and consent generations|Reopen; run `compact-relationships` if the graph has redundant inferred edges|
|Schema version 7 with the expected shape|Run the reviewed v7→v10 transaction|Preserve all canonical rows and import IDs; add connector metadata with safe defaults, import failures, graph bounds, and consent generations|Reopen and replay or re-select bookmark exports|
|Schema version 6 with the expected shape|Run the reviewed v6→v10 transaction|Preserve all canonical rows; add bookmark history, graph bounds, and consent generations|Reopen and re-index approved roots or imports|
|Schema version 5 with the expected shape|Run the reviewed v5→v10 transaction|Preserve hashes, extractor identity, anchors, relationships, and source identity; add relationship envelope defaults and later additive fields|Reopen and re-index approved roots|
|Schema version 4 with the expected shape|Run the reviewed v4→v10 transaction|Preserve canonical evidence; add extraction metadata and later additive fields with safe defaults|Reopen and re-index approved roots|
|Schema version 3 with the expected shape|Run the reviewed v3→v10 transaction|Preserve canonical evidence; add PDF page/warning metadata and later additive fields|Reopen and re-index approved roots|
|Schema version 2 with the expected shape|Run the reviewed v2→v10 transaction|Preserve canonical evidence; add `index_jobs`, extraction metadata, and later additive fields with safe defaults|Reopen and re-index approved roots|
|Schema version 1|Reject before migration|The marker is not overwritten because its content-version uniqueness contract is incompatible|Rebuild from the original source files or export outside LOOM|
|Missing marker on a non-empty database|Reject before migration|No tables or marker are created|Recover from a known LOOM export or rebuild from source files|
|Malformed known version or unknown future version|Reject before migration with a named `UnsupportedSchemaVersion` reason|The existing marker and canonical rows are left untouched|Use a compatible LOOM release or rebuild from source files|

## Rebuild and migration rules

- The checked-in migration fixture is [`tests/fixtures/schema-v2.sql`](../tests/fixtures/schema-v2.sql).
  It contains populated source, version, passage, and relationship rows rather than only an empty
  marker.
- Opening a version-2 fixture creates `index_jobs`, PDF/image metadata defaults, relationship
  envelope defaults, bookmark tables, consent generations, and records version 10 in one transaction.
  The migration never recomputes or
  replaces canonical hashes, extractor identity, anchors, or relationships.
- The FTS5 table and its vocabulary projections are disposable. On open, LOOM issues the FTS5
  `rebuild` command from canonical passages unless the checks in
  [FTS5 freshness on open](#fts5-freshness-on-open) pass. `fts-health` compares a fresh scratch
  tokenizer projection with the current vocabulary; `fts-repair` rebuilds only derived state. A
  full source re-index remains the recovery path for missing canonical records.
- A malformed version-2 marker fails with a named reason such as `schema version 2 is missing
  required table \`source_roots\`` before any new table is created. Unknown and pre-alpha versions
  remain untouched.
- Version-3 databases receive `parse_warnings_json` (`[]`), nullable `page_count`,
  `extraction_metadata_json` (`{}`), and relationship envelope defaults in a single transaction.
  Existing canonical hashes, passages, anchors, and relationship rows are not rewritten; the
  version marker advances only after the columns, bookmark tables, and derived projections succeed.
- Version-6 databases receive the bookmark import, current-record, and per-item outcome tables plus
  the URL lookup index. The migration is additive and leaves existing artifacts, versions, passages,
  and relationships byte-for-byte intact.
- Version-7 databases receive `source_application` and `export_version` (`unknown`),
  `permissions_json` (`["read_selected_file"]`), `skipped_fields_json` (`[]`), and `status`
  (`complete`) on `bookmark_imports`, plus the empty `bookmark_import_failures` table. Import IDs,
  records, and artifacts are unchanged, so replaying an export after migration returns the same
  import.
- Version-8 databases receive the relationship source, target, and edge indexes, the
  `relationships_envelope_insert`/`_update` check triggers, and the empty
  `relationship_compactions` table. Existing relationship rows are not rewritten; the triggers only
  check new and updated rows.
- Version-9 databases receive `source_roots.scope_generation` with a zero default and nonnegative
  constraint. Root IDs, enabled states, hashes, passage IDs, anchors, and checkpoints are unchanged.
  A version-10 database missing this column is refused before any migration writes occur.
- The compatibility tests cover create/open, populated v2 migration, derived-index rebuild,
  malformed-v2 refusal, unknown-version refusal, and canonical-row preservation on reopen.

## FTS5 freshness on open

Triggers update the index in the same transaction as the passages, so a crash during a write or a
rebuild leaves both or neither. Each rebuild made on open commits a marker with it, the
`schema_meta` key `fts_projection`, holding the SQLite library version and SQLite's own
`PRAGMA schema_version` counter. The next open skips the rebuild only when the marker still matches
and the index covers the same number of rows, with the same row ID total, as `passages`. Neither
check reads passage text.

|What happened to the file|On open|
|---|---|
|Written by a LOOM without the marker, or the marker was removed|Rebuilt once|
|Triggers or the FTS5 table dropped, changed or recreated, even if row counts still match|Rebuilt; any schema change moves the counter|
|`VACUUM`, including LOOM's own after a deletion|Rebuilt once; `VACUUM` also moves the counter|
|LOOM now bundles another SQLite version|Rebuilt once|
|Index rows missing, extra, or renumbered by a dump and restore|Rebuilt|
|Passages written by an older LOOM or another program, with the stored triggers active|Already in the index; no rebuild needed|
|Passage text changed with triggers disabled on that connection only (no schema change)|**Not detected**|
|Index entries rewritten directly under an existing row ID|**Not detected**|
|Damaged index pages, or a file copied while it was being written, with row IDs intact|**Not detected**|

Earlier builds rebuilt on every open and so also healed the last three rows. They now need
`fts-repair`; `fts-health` reports them. Neither changes canonical rows.

A read-only database file is still refused on open.

## Support policy

The background queue has its own operational version, independent of canonical schema 10.
Runtime v6 adds bounded semantic staging and active-pointer publication with canonical/policy
mutation fences. Released v5 adds directory manifests/quanta and locator deletion/update fences.
Recognized v5/v4/v3/v2 and legacy queues require explicit `upgrade-job-runtime` under kernel worker
ownership; ordinary
canonical open never silently upgrades them. Existing FTS/file/directory jobs and manifest units
survive the transactional upgrade; v5 migration copies children/parents with reviewed FK ordering.
Unknown layouts, stale extension objects under older markers and invalid copied rows roll back. Older
workers must refuse v6 before claiming work. Portable exports exclude runtime rows/indexes/triggers;
restore validates the runtime and clears its manifests and claims. See [background jobs](BACKGROUND_JOBS.md).

Current semantic queries/foreground rebuild require runtime v6. Earlier runtimes have no semantic
capability fences: upgrade discards their unverifiable legacy vectors/manifests, while preserving
canonical evidence and queued file/directory work. Rebuild afterward. Semantic deletion remains
available on recognized older layouts; this is not a guarantee about an older binary's no-op drop.

Runtime v6 supports only its exact checked-in layout. Released v5 is a supported, explicitly
migrated input with unit checksums and all ownership
fences. Earlier unpushed, unreleased development prototypes also used the v5 marker; they are not
supported migration inputs. A marker alone never authorizes migration or deletion: an unrecognized
shape remains canonically readable but refuses queue operations and destructive runtime changes.
Private runtime namespace checks are case-insensitive, matching SQLite identifier semantics.

Schema version 10 is the supported local format. Versions 2 through 9 are supported by reviewed
transactional migrations. Version 1 and unknown/future versions are intentionally rejected; LOOM
does not promise to infer or rewrite an unrecognized format. Users with a rejected database keep
the original file and must either use a compatible release, restore a known export, or rebuild from
the original sources. [Portable export/import](PORTABILITY.md) is a separate, explicit operation
and is never silently substituted for a failed migration.
