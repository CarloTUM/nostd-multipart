//! OTA-style upload with [edge-http]: a plain HTML `<input type="file">` form, no
//! JavaScript. The handler takes the request body from `Connection::split()`,
//! which is an `embedded_io_async::Read`, and streams it through
//! `MultipartReaderAsync` with a 1 KiB buffer. The part named `firmware` goes to
//! a "flash" sink chunk by chunk, so the image never has to fit in RAM. Here the
//! sink only counts bytes and computes a CRC-32; on a board it would be the flash
//! driver.
//!
//! The handler is the same on embassy-net or esp-idf; only the acceptor in `run`
//! (`edge-nal-std` here) differs.
//!
//! Run with `cargo run --release` and open <http://localhost:8881>, or
//! `curl -F version=1.0.0 -F firmware=@image.bin http://localhost:8881/`.
//!
//! [edge-http]: https://crates.io/crates/edge-http

use core::fmt::{Debug, Display};

use edge_http::io::server::{Connection, DefaultServer, Handler};
use edge_http::io::Error;
use edge_http::Method;
use edge_nal::{TcpBind, TcpSplit};
use embedded_io_async::{Read, Write};
use nostd_multipart::{MultipartReaderAsync, Parser, ReadError};

const FORM: &str = r#"<!doctype html>
<meta charset="utf-8">
<title>edge-http + nostd-multipart</title>
<form method="post" enctype="multipart/form-data">
  <p><input name="version" placeholder="version" value="1.0.0">
  <p><input type="file" name="firmware">
  <p><button>Upload</button>
</form>
"#;

/// Stand-in for a flash driver: counts bytes and keeps a CRC-32 (IEEE).
struct FlashSink {
    len: u32,
    crc: u32,
}

impl FlashSink {
    fn new() -> Self {
        FlashSink { len: 0, crc: !0 }
    }

    fn write(&mut self, data: &[u8]) {
        self.len += data.len() as u32;
        for &b in data {
            self.crc ^= u32::from(b);
            for _ in 0..8 {
                self.crc = (self.crc >> 1) ^ (0xEDB8_8320 & (self.crc & 1).wrapping_neg());
            }
        }
    }
}

/// Why an upload was rejected.
enum UploadError<E> {
    NotMultipart,
    NoFirmware,
    Read(ReadError<E>),
}

impl<E> From<ReadError<E>> for UploadError<E> {
    fn from(e: ReadError<E>) -> Self {
        UploadError::Read(e)
    }
}

/// Streams the body, writing the `firmware` part to `flash`.
async fn receive<R: Read>(
    content_type: &str,
    body: R,
    flash: &mut FlashSink,
) -> Result<(), UploadError<R::Error>> {
    let parser: Parser<'_, 256, 8> = Parser::from_content_type(content_type.as_bytes())
        .map_err(|_| UploadError::NotMultipart)?;
    let mut reader = MultipartReaderAsync::<_, 1024, 256, 8>::new(body, parser);
    let mut found = false;
    while let Some(part) = reader.next_part().await? {
        if part.name().is_some_and(|n| n == "version") {
            // A small text field: copy it out (`None` if longer than the buffer).
            let mut version = [0u8; 32];
            if let Some(n) = reader.read_body(&mut version).await? {
                println!("version: {}", String::from_utf8_lossy(&version[..n]));
            }
        } else if part.name().is_some_and(|n| n == "firmware") {
            // The file: streamed chunk by chunk, zero-copy from the 1 KiB buffer.
            found = true;
            while let Some(chunk) = reader.next_chunk().await? {
                flash.write(chunk);
            }
        }
    }
    if found {
        Ok(())
    } else {
        Err(UploadError::NoFirmware)
    }
}

struct Upload;

impl Handler for Upload {
    type Error<E>
        = Error<E>
    where
        E: Debug;

    async fn handle<T, const N: usize>(
        &self,
        _task_id: impl Display + Copy,
        conn: &mut Connection<'_, T, N>,
    ) -> Result<(), Self::Error<T::Error>>
    where
        T: Read + Write + TcpSplit,
    {
        // The headers (with the boundary in `Content-Type`) and the body, which
        // edge-http has already de-chunked / length-limited.
        let (headers, body) = conn.split();

        if headers.path != "/" {
            return conn.initiate_response(404, Some("Not Found"), &[]).await;
        }
        match headers.method {
            Method::Get => {
                conn.initiate_response(200, Some("OK"), &[("Content-Type", "text/html")])
                    .await?;
                conn.write_all(FORM.as_bytes()).await
            }
            Method::Post => {
                let content_type = headers.headers.content_type().unwrap_or("");
                let mut flash = FlashSink::new();
                let result = receive(content_type, body, &mut flash).await;

                // `initiate_response` drains whatever is left of the body, so a
                // rejected upload does not break keep-alive.
                let (status, reason, msg) = match result {
                    Ok(()) => {
                        let crc = !flash.crc;
                        let msg = format!("firmware: {} bytes, crc32 {crc:08x}\r\n", flash.len);
                        print!("{msg}");
                        (200, "OK", msg)
                    }
                    Err(UploadError::Read(ReadError::Io(e))) => return Err(e),
                    Err(e) => {
                        let msg = match e {
                            UploadError::NotMultipart => "expected multipart/form-data\r\n",
                            UploadError::NoFirmware => "no part named \"firmware\"\r\n",
                            UploadError::Read(_) => "malformed multipart body\r\n",
                        };
                        (400, "Bad Request", msg.into())
                    }
                };
                conn.initiate_response(status, Some(reason), &[("Content-Type", "text/plain")])
                    .await?;
                conn.write_all(msg.as_bytes()).await
            }
            _ => {
                conn.initiate_response(405, Some("Method Not Allowed"), &[])
                    .await
            }
        }
    }
}

async fn run(server: &mut DefaultServer) -> Result<(), Error<std::io::Error>> {
    let addr = "127.0.0.1:8881";
    let acceptor = edge_nal_std::Stack::new()
        .bind(addr.parse().unwrap())
        .await
        .map_err(Error::Io)?;
    println!("http://{addr}/");
    server.run(None, acceptor, Upload).await
}

fn main() {
    let mut server = DefaultServer::new();
    futures_lite::future::block_on(run(&mut server)).unwrap();
}
