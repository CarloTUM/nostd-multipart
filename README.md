# nostd-multipart

[![crates.io](https://img.shields.io/crates/v/nostd-multipart.svg)](https://crates.io/crates/nostd-multipart)
[![docs.rs](https://docs.rs/nostd-multipart/badge.svg)](https://docs.rs/nostd-multipart)
[![CI](https://github.com/CarloTUM/nostd-multipart/actions/workflows/ci.yml/badge.svg)](https://github.com/CarloTUM/nostd-multipart/actions/workflows/ci.yml)
![MSRV 1.81](https://img.shields.io/badge/MSRV-1.81-blue)
![license](https://img.shields.io/crates/l/nostd-multipart.svg)

A streaming `multipart/form-data` parser and encoder for `#![no_std]` Rust that
never allocates and never panics.

I wrote this because I needed an embedded HTTP server to take a firmware
upload from a plain HTML `<input type="file">` form, and the upload was
much bigger than the RAM I had to hold it in
([picoserve#91](https://github.com/sammhicks/picoserve/issues/91)). With
this crate, a 256-byte parser and a 1 KiB buffer are enough to stream a
file of any size straight into flash.

There is no heap, no `unsafe` and no dependency behind it. You hand it bytes
as they arrive, and file contents come back as slices of your own buffer, so
the only thing it copies is header lines. All memory is fixed at compile time
through const generics. It builds for `thumbv7em-none-eabihf` and
`riscv32imc-unknown-none-elf`.

## Receiving an upload

Most embedded servers give you the request body as an `embedded_io::Read` or
an `embedded_io_async::Read`. Enable the matching feature and
`MultipartReader` does the buffering for you:

```toml
[dependencies]
nostd-multipart = { version = "0.1.2", features = ["embedded-io"] }
```

```rust
use nostd_multipart::{MultipartReader, Parser};

let parser: Parser<'_, 256, 8> = Parser::from_content_type(content_type)?;
let mut reader = MultipartReader::<_, 1024, 256, 8>::new(socket, parser);
let mut version = [0u8; 32];
while let Some(part) = reader.next_part()? {
    if part.name().is_some_and(|n| n == "version") {
        // Small text field: copy it out. `None` means it did not fit.
        let n = reader.read_body(&mut version)?.ok_or(TooLong)?;
        log(&version[..n]);
    } else if part.name().is_some_and(|n| n == "firmware") {
        // File: stream it, zero-copy. Slices live in the 1 KiB buffer.
        while let Some(chunk) = reader.next_chunk()? {
            flash(chunk);
        }
    }
    // Parts you don't read are skipped by the next `next_part()`.
}
```

`next_part` returns a `PartInfo` with the part's `name()`, `filename()` and
the raw `Content-Disposition`; the reader also implements `embedded_io::Read`
for the current part's body, so `read_exact` works on a field. `next_event()`
gives you the raw events (and the other headers) whenever you need them, and
the two styles can be mixed.

With `embedded-io-async` you get `MultipartReaderAsync`, which has the same
methods, `.await`ed. There is a complete upload handler for each of these:

| server                                          | example                         |
|-------------------------------------------------|---------------------------------|
| [picoserve](https://crates.io/crates/picoserve) | `examples/picoserve-upload`     |
| [edge-http](https://crates.io/crates/edge-http) | `examples/edge-http-upload`     |
| bare metal, blocking                            | `examples/thumbv7em-mock-flash` |

The first two run on your PC: `cd` into the directory, `cargo run --release`
and open the URL it prints.

### Driving the parser yourself

The readers are a thin layer over a sans-IO parser, which needs no feature
flag and gives you one event per call. This loop writes the part named
`firmware` to flash:

```rust
use nostd_multipart::{content_disposition, Event, Parser};

fn receive(
    content_type: &[u8],
    mut read: impl FnMut(&mut [u8]) -> usize,
    mut flash: impl FnMut(&[u8]),
) -> Result<(), nostd_multipart::Error> {
    let mut parser: Parser<'_, 256, 8> = Parser::from_content_type(content_type)?;
    let mut buf = [0u8; 1024]; // must be >= parser.min_buffer()
    let (mut start, mut end, mut eof) = (0, 0, false);
    let mut is_firmware = false;
    loop {
        let (consumed, event) = parser.parse(&buf[start..end], eof)?;
        start += consumed;
        match event {
            Some(Event::Header { name, value }) if name.eq_ignore_ascii_case(b"content-disposition") => {
                let cd = content_disposition(value)?;
                is_firmware = cd.name().is_some_and(|n| n == "firmware");
            }
            Some(Event::Data(bytes)) if is_firmware => flash(bytes),
            Some(Event::Finished) => return Ok(()),
            _ => {}
        }
        if consumed == 0 && event.is_none() {
            // The parser needs more bytes: compact the buffer, then read.
            buf.copy_within(start..end, 0);
            end -= start;
            start = 0;
            let n = read(&mut buf[end..]);
            eof = n == 0;
            end += n;
        }
    }
}
```

Each part produces `PartStart`, any number of `Header { name, value }`,
`HeadersEnd`, any number of `Data(..)` and then `PartEnd`. `Finished` comes
after the closing boundary. A `Data` event is never empty, and joining all
`Data` slices of a part gives you exactly that part's body.

To watch that loop work without a board:

```sh
cargo run --release --features std --example form_server
```

This serves a plain HTML upload form on <http://127.0.0.1:8080> and streams
every submission through the loop above (256-byte parser, 1 KiB buffer),
printing each part's size and CRC-32. Upload something large to see that
memory stays flat.

## Sending a form

```rust
use nostd_multipart::{Encoder, Part};

let mut enc = Encoder::new(b"boundary").unwrap();
let part = Part {
    name: b"file",
    filename: Some(b"a.bin"),
    content_type: Some(b"application/octet-stream"),
};
let mut out = [0u8; 64]; // any size works, the calls are resumable
loop {
    let (n, done) = enc.write_part_header(&part, &mut out).unwrap();
    // send out[..n]
    if done { break; }
}
// send the file bytes yourself, then:
loop {
    let (n, done) = enc.write_close(&mut out);
    // send out[..n]
    if done { break; }
}
```

With the `embedded-io` feature you can skip the loops:
`enc.write_part_header_to(&part, &mut socket)?`, then write the file bytes,
then `enc.write_close_to(&mut socket)?` (async: the `_async` variants). They
encode through a 64-byte stack buffer.

`Encoder::content_length` computes the exact body size for the
`Content-Length` header up front. `boundary_from_random` turns a few RNG bytes
into a valid boundary. Field names and file names are escaped the way browsers
escape them (`"` → `%22`, CR → `%0D`, LF → `%0A`). The encoder also escapes
`\` as `\\`, as described in [DESIGN.md §11](DESIGN.md).

## Feature flags

| feature             | what it adds                                                                                  |
|---------------------|-----------------------------------------------------------------------------------------------|
| `embedded-io`       | `MultipartReader` over an `embedded_io::Read`, and encoder methods that write into an `embedded_io::Write` |
| `embedded-io-async` | `MultipartReaderAsync` and the `_async` encoder methods, the same for `embedded-io-async`     |

None are enabled by default. (`std` exists only to build the host examples;
`Error` implements `core::error::Error` regardless.)

## How much memory?

The crate never allocates. All of its memory is in your stack or your
statics:

| type                                    | 64-bit       | 32-bit         |
|-----------------------------------------|-------------:|---------------:|
| `Parser<'_, 512, 16>` (defaults)        | 552 B        | 532 B          |
| `Parser<'_, 256, 8>`                    | 296 B        | 276 B          |
| `Parser<'_, 128, 4>`                    | 168 B        | 148 B          |
| `Encoder<'_>`                           | 32 B         | 16 B           |
| `MultipartReader<'_, R, 1024, 512, 16>` | 1648 B + `R` | 1592 B + `R`   |
| `MultipartReader<'_, R, 256, 128, 8>`   | 496 B + `R`  | 440 B + `R`    |
| `PartInfo<256>` (from `next_part`)      | 272 B        | 264 B          |

A parser takes `LINE + 5 * size_of::<usize>()` bytes, and a test checks that
this holds. `PartInfo<LINE>` holds a copy of the part's `Content-Disposition`
value and takes `LINE + 2 * size_of::<usize>()` bytes on your stack.

- **`LINE`** is the longest header line you accept, CRLF included. Browsers
  send `Content-Disposition` lines of about 60 bytes plus the file name. 256 is
  comfortable, and 128 is enough for short file names.
- **`MAX_HEADERS`** is just a counter and takes no storage.
- **Your read buffer** must be at least `parser.min_buffer()` bytes
  (boundary length + 14, at most 84). Any buffer larger than that only makes
  the `Data` events bigger. It never changes the result.

In numbers: `examples/stream_upload.rs` streams a 50 MiB upload through a
1 KiB buffer at about 300 MiB/s. The `thumbv7em-mock-flash` example, which
uses the part-level API, builds to a 6.8 KiB Cortex-M4F binary.

## What you can rely on

- Framing follows RFC 2046 §5.1.1 and RFC 7578. That covers the preamble and
  epilogue, up to 8 bytes of transport padding after a boundary, and bodies
  with zero parts. If the input ends before the closing boundary, you get
  `Error::UnexpectedEof`.
- A boundary that is only a prefix of a longer token never matches. A stray
  `\r\n--`, a partial delimiter or a lone LF is ordinary data.
- Chunking doesn't matter. You get the same events whether you feed the body
  all at once or one byte at a time.
- The parser always makes progress. If you pass at least `min_buffer()` bytes
  (or set `eof`), each call consumes input, returns an event, or fails. After
  an error it keeps returning that error, and once it has finished it keeps
  returning `Finished`.
- Header names must be RFC 7230 tokens. UTF-8 values are accepted, obs-fold
  and bare LF are rejected. Headers are passed to you in order, without
  interpretation.
- `content_disposition` parses RFC 2183 parameters and decodes quoted-pairs
  and the browser escapes `%22 %0D %0A` without allocating. `filename*` is
  returned raw.
- Library code is compiled with `panic`, `unwrap`, `expect`, indexing,
  unchecked arithmetic and `unreachable` denied, and has no recursion.

## What it deliberately doesn't do

- Accept bare `\n` line endings. RFC 2046 requires CRLF.
- Expand nested `multipart/mixed` parts (deprecated by RFC 7578 §4.3). The
  inner body is passed through as opaque data.
- Convert charsets, decode `Content-Transfer-Encoding` or RFC 5987
  `filename*`, or store headers for you.

The full specification, including every edge case, is in [`DESIGN.md`](DESIGN.md).

## Testing

A parser that runs on a device you can't easily reflash shouldn't have
surprises. So apart from the ordinary tests, it is compared against a second,
independent parser written straight from DESIGN.md, on every possible way of
splitting small inputs into chunks, and against
[`multer`](https://crates.io/crates/multer). The fixtures are real request
bodies captured from Chrome, Firefox, curl, Python `requests` and Node. On
top of that there are five fuzz targets, [Kani](https://github.com/model-checking/kani)
proofs that the parser cannot panic on short inputs, and a CI gate for 100 %
line coverage of `src/`.

`cargo test --all-features` runs everything except fuzzing, coverage and Kani.
[TESTING.md](TESTING.md) says where each of these lives and what exactly Kani
proves.

## Minimum supported Rust version

Rust 1.81, checked in CI.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted
for inclusion in the work by you, as defined in the Apache-2.0 license, shall be
dual licensed as above, without any additional terms or conditions.
