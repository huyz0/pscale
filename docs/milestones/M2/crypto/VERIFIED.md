# M2 part crypto: evidence

Run 2026-12-20 in a 4-core x86-64 cloud container; numbers are provisional and relative.

- AC-80: `sha256_matches_fips_180_4_abc`, `hmac_matches_rfc_4231_case_2`, `hkdf_matches_rfc_5869_case_1`, `streaming_sha256_equals_one_shot_for_every_split`, `derivation_info_is_the_length_prefixed_format`
- AC-81: `aes_gcm_opens_test_case_14`, `module_aead_opens_test_case_14`, `aes_gcm_round_trips_and_refuses_every_tampered_input`, `module_aead_round_trips_with_a_fresh_nonce_per_seal`, `seeded_aead_repeats_under_its_seed_and_never_reuses_a_nonce`, `either_aead_opens_what_the_other_sealed`
- AC-82: `derived_keys_are_deterministic_and_separated`, `sst_and_entry_keys_never_collide_on_equal_bytes`, `derive_refuses_inputs_past_its_bound`
- AC-83: `hmac_verify_accepts_the_tag_and_refuses_any_other`, `key_debug_prints_no_key_byte`
- AC-84: `seeded_random_is_reproducible_and_seed_dependent`, `module_random_fills_and_two_fills_differ`
- AC-85: `scripts/check-rust.py` passes with `pscale-crypto` the only crate naming aws-lc-rs; its planted cases (including the sim feature in a normal dependency) are in `scripts/selftest-checks.py`
- AC-86: `fips_build_runs_in_approved_mode` under the gate's `--all-features` tests; `default_build_reports_fips_mode_without_panicking` under its default-features step
- AC-87: `scripts/gate.sh` passed; `pscale-crypto` files 96.2% to 100% lines, workspace 99.58%

Performance (`cargo bench -p pscale-crypto`, provisional): `ModuleAead` seal 32 KiB 8.8 GiB/s, open
32 KiB 7.6 GiB/s (the open figure includes a 32 KiB copy to restore the sealed bytes each
iteration), SHA-256 1.34 GiB/s in 1 MiB updates; 0 heap allocations per seal, open and update (the
bench asserts it). Both AES-GCM figures are over the 1 GiB/s budget.

Seen red: zeroing the derivation's length prefixes fails
`derivation_info_is_the_length_prefixed_format`; a seeded seal that stops drawing its nonce fails
`seeded_aead_repeats_under_its_seed_and_never_reuses_a_nonce`.
