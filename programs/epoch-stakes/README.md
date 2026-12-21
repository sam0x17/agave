This is the Agave v5.0 runtime prototype for [SIMD-0676]. It also uses the
[BLS signer-index amendment] to SIMD-0326. Version 1 has 248-byte
entries and retains the current snapshot epoch and seven previous epochs.
Snapshots created with the earlier 264-byte prototype must be regenerated.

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

Agave's `VoteStateView` currently reads vote accounts through V4. The prototype
copies each commission rate at the epoch boundary and publishes a zero location
for accounts without one. [SIMD-0701] keeps both commission rates as scalar
values in V5 and requires a zero location until SIMD-0674. V5 support needs a
reader for the new layout before the prototype can use those accounts.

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

[SIMD-0676]: https://github.com/solana-foundation/solana-improvement-documents/blob/main/proposals/0676-on-chain-epoch-stakes.md
[BLS signer-index amendment]: https://github.com/solana-foundation/solana-improvement-documents/pull/727
[SIMD-0701]: https://github.com/solana-foundation/solana-improvement-documents/blob/main/proposals/0701-vote-account-v5.md
