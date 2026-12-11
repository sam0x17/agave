This is the Agave v5.0 runtime prototype for [SIMD-0676]. It also uses the
[BLS signer-index amendment] to SIMD-0326. The account layout has 248-byte
entries and retains the current snapshot epoch and seven previous epochs.
Publication starts with version 2. The decoder can read the shared fields
of archived 264-byte V1 prototype entries. Snapshot restore requires V2
for accounts published under the feature.

The snapshot taken at the start of epoch E supplies consensus in E + 1.
The leader-schedule offset must equal the normal epoch length. Genesis,
activation, publication, and snapshot restoration reject incompatible offsets
while this feature is active. Custom schedules keep their existing behavior
when the feature is inactive. Activation does not backfill earlier epochs.

Publication copies the admitted boundary vote states before reward distribution.
Snapshot loading validates the restored epoch accounts against the historical
manifest and rebuilds their cache fields. Full historical vote states remain in
the manifest for authorized voters, migration rewards and other omitted inputs.
The cache retains eight epochs while this feature is active so those legacy
inputs remain available for every retained account. No snapshot wire fields are
removed, and collector payment rules are unchanged.

This revision supports vote-state formats through V4. Those formats have scalar
commissions and no registered location, so the location field is zero. The
format can encode the signed coordinates specified by SIMD-0674. Reading future
location fields and selecting future V5 commission schedules requires the
corresponding vote-state APIs to land first.

Tests cover the wire offsets and absent values, invalid accounts, publication
and closure, funding, raw commissions, old reward tuples, excluded BLS entries,
full and incremental snapshot archive restoration, and schedule-offset checks.
Run the runtime and account-format tests from the workspace root with:

```sh
cargo test --locked -p solana-runtime -p solana-epoch-stakes-program --features agave-unstable-api --lib
cargo test --locked -p solana-cli --features agave-unstable-api --lib feature::tests
```

The feature remains unactivated. Future vote-state adapters and removal of
redundant snapshot wire fields are still required before this prototype can
replace the complete historical manifest data.

[SIMD-0676]: https://github.com/solana-foundation/solana-improvement-documents/pull/676
[BLS signer-index amendment]: https://github.com/solana-foundation/solana-improvement-documents/pull/727
