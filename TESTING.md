# How nostd-multipart is tested

Every check below is independent of the others. `cargo test --all-features`
runs everything except fuzzing, coverage and Kani.

- **Reference oracle.** A separate whole-buffer parser written straight from
  DESIGN.md shares no code with the real one (`tests/oracle.rs`).
- **Exhaustive chunking.** Every possible split of 36 small bodies is tested,
  and every other test body gets random and 1-byte splits
  (`tests/exhaustive.rs`).
- **Round-trip property tests.** Encoder output goes through the parser with
  adversarial names and data (`tests/encoder.rs`).
- **Differential testing** against [`multer`](https://crates.io/crates/multer)
  (`tests/proptests.rs`).
- **Real clients.** Captured bodies from a plain HTML form submitted by
  Chrome and Firefox, from curl, Python `requests` and Node `FormData`, plus
  the RFC examples (`tests/fixtures/`, `tests/vectors.rs`).
- **Fuzzing.** There are 5 libFuzzer targets in `fuzz/` (parser under arbitrary
  chunking, encoder round trip, header helpers, the reader adapter's events and
  its part-level API). Before 0.1.0 each ran for 10 minutes (2–30 M executions)
  and found nothing.
- **100 % line coverage** of `src/`, enforced in CI. Every `Error` variant is
  produced by at least one test.
- **Kani model checking.** See the next section.

## Kani proofs

[Kani](https://github.com/model-checking/kani) proves, for *every* possible
input of a given length, that the parser never panics and that
`consumed <= input.len()`. It also proves that `Data` is non-empty and lies
within the consumed bytes, and that a call with `eof` always makes progress.
CBMC can't handle symbolic input *lengths* on this code, so each harness fixes
the length.

The harnesses come in two sets:

- **Default set (`cargo kani --all-features`).** It runs in CI on a
  standard 16 GB GitHub runner. It covers inputs of 4 and 6 bytes in every
  parser state, the header state with 4 bytes, `content_disposition` on 4
  bytes, and `boundary_from_random`.
- **Full set (`RUSTFLAGS="--cfg kani_full" cargo kani --all-features`).**
  It needs a large machine and takes hours. For the 0.1.0 release it
  additionally proved inputs of 8 bytes, any split of 4 bytes across two
  `parse` calls, and the header state with 6 bytes. The remaining rungs (10
  and 12 bytes, 8-byte headers, 6/8-byte `content_disposition`, the encoder)
  are there for anyone with the hardware to finish them.

## Fixtures

To regenerate the real-client fixtures, run `tests/fixtures/capture/capture.sh`.
It needs curl, python3 with `requests`, and node ≥ 18.
`tests/fixtures/capture/browsers.sh` captures the HTML form
(`form.html`) from headless Chrome and Firefox.
