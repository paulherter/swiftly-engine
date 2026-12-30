//! The log writer: every line goes to stdout (some log windows of a NAS show only that) and into the in-memory ring that the
//! support bundle reads.

use std::io::Write;

use tracing_subscriber::fmt::MakeWriter;

#[derive(Clone, Copy)]
pub struct Tee;

pub struct TeeWriter(Vec<u8>);

impl<'a> MakeWriter<'a> for Tee {
    type Writer = TeeWriter;
    fn make_writer(&'a self) -> TeeWriter {
        TeeWriter(Vec::new())
    }
}

impl Write for TeeWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Drop for TeeWriter {
    /// One event is one writer: write it to stdout whole and keep its lines.
    fn drop(&mut self) {
        let mut out = std::io::stdout().lock();
        let _ = out.write_all(&self.0).and_then(|()| out.flush());
        drop(out);
        for line in String::from_utf8_lossy(&self.0).lines() {
            engine_api_swiftly::logring::push(line);
        }
    }
}
