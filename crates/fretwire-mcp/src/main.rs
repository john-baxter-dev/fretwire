//! fretwire-mcp — the editor as an MCP server, for AI assistants (Claude Code, Claude Desktop,
//! anything that speaks the Model Context Protocol over stdio).
//!
//! Not a mechanical bridge over the 70-command surface: a **curated dozen-odd tools** with
//! summarized, human-readable results (`server.rs`), because the command layer's DTOs exist to
//! *render*, not to reason over. Half of them need no pedal — they read fretwire export files and
//! the model catalog — and those are the half most of the interesting work lives in.
//!
//! **Safety is gated, not defaulted.** Out of the box the server is read-only: it can describe,
//! list and diff, and connect to the pedal to read. Tools that change the edit buffer
//! exist only with `--allow-writes`; arbitrary preset saving (`preset_save`) only with
//! `--allow-save`; `--allow-install` independently enables guarded empty-slot installation. An ungated tool is simply not listed, so an assistant cannot be talked into a
//! write the operator didn't enable. Firmware, bootloader and DFU traffic never appear here, per
//! `docs/safety.md`.
//!
//! stdout is the protocol channel — every log line goes to stderr.

mod guarded;
mod offline;
mod server;
mod summary;

use clap::Parser;
use rmcp::ServiceExt;
use std::{
    io::IsTerminal,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll},
};
use tokio::io::{AsyncRead, ReadBuf};

#[derive(Parser)]
#[command(name = "fretwire-mcp", version, about)]
struct Args {
    /// Expose the tools that change the pedal's edit buffer (parameters, bypass, blocks,
    /// snapshots, preset changes, undo). Nothing persists until a save; a power cycle reverts.
    #[arg(long)]
    allow_writes: bool,
    /// Expose `preset_save`, which overwrites a preset in flash. Implies --allow-writes.
    #[arg(long)]
    allow_save: bool,
    /// Enable verified installation into empty Helix Floor slots, without generic edit/save tools.
    #[arg(long)]
    allow_install: bool,
}

fn main() {
    let args = Args::parse();
    tracing_subscriber::fmt()
        .with_env_filter(log_filter())
        .with_writer(std::io::stderr)
        // Colors only when a person is looking (issue #19), and not when `NO_COLOR` is set.
        .with_ansi(
            std::io::stderr().is_terminal()
                && std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty()),
        )
        .init();
    tracing::info!(
        version = fretwire_core::VERSION,
        commit = fretwire_core::BUILD_ID,
        writes = args.allow_writes || args.allow_save,
        save = args.allow_save,
        install = args.allow_install,
        "fretwire-mcp starting"
    );
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("building the tokio runtime")
        .block_on(run(args));
}

async fn run(args: Args) {
    let gates = server::Gates {
        writes: args.allow_writes || args.allow_save,
        save: args.allow_save,
        install: args.allow_install,
    };
    let input_closed = Arc::new(AtomicBool::new(false));
    let fretwire = server::Fretwire::new(gates, Arc::clone(&input_closed));
    let session = fretwire.session();

    // Same keepalive as the GUI and the daemon — a long-lived process holding a session must
    // drain the pedal's status channel. Pushes are logged and otherwise dropped: the assistant
    // reads fresh state on every call.
    fretwire_commands::spawn_heartbeat(server::LogSink, session.clone());

    let transport = (
        MonitoredInput {
            inner: tokio::io::stdin(),
            input_closed,
        },
        tokio::io::stdout(),
    );
    let running = match fretwire.serve(transport).await {
        Ok(r) => r,
        Err(e) => {
            tracing::error!("MCP handshake failed: {e}");
            std::process::exit(1);
        }
    };
    let quit = running.waiting().await;
    tracing::info!(?quit, "client went away");

    // Mirror the GUI's exit handler: tear the session down cleanly so the pedal returns to
    // standalone, exactly as HX Edit does when it quits.
    let taken = session.lock().ok().and_then(|mut g| g.take());
    if let Some(mut s) = taken {
        tracing::info!("closing the device session");
        let _ = s.close();
    }
}

struct MonitoredInput<R> {
    inner: R,
    input_closed: Arc<AtomicBool>,
}

impl<R: AsyncRead + Unpin> AsyncRead for MonitoredInput<R> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let filled_before = buffer.filled().len();
        let can_read = buffer.remaining() > 0;
        match Pin::new(&mut self.inner).poll_read(context, buffer) {
            Poll::Ready(Ok(())) if can_read && buffer.filled().len() == filled_before => {
                self.input_closed.store(true, Ordering::SeqCst);
                Poll::Ready(Ok(()))
            }
            Poll::Ready(Err(error)) => {
                self.input_closed.store(true, Ordering::SeqCst);
                Poll::Ready(Err(error))
            }
            result => result,
        }
    }
}

/// `RUST_LOG` with nusb damped to warnings unless asked for — its debug output is a firehose.
fn log_filter() -> tracing_subscriber::EnvFilter {
    match std::env::var("RUST_LOG") {
        Ok(v) if !v.is_empty() => {
            let damped = if v.contains("nusb") {
                v
            } else {
                format!("{v},nusb=warn")
            };
            tracing_subscriber::EnvFilter::new(damped)
        }
        _ => tracing_subscriber::EnvFilter::new("info,nusb=warn"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::poll_fn;

    async fn read_once(reader: &mut (impl AsyncRead + Unpin)) -> std::io::Result<usize> {
        let mut bytes = [0; 8];
        let mut buffer = ReadBuf::new(&mut bytes);
        poll_fn(|context| Pin::new(&mut *reader).poll_read(context, &mut buffer)).await?;
        Ok(buffer.filled().len())
    }

    #[tokio::test]
    async fn eof_sets_shared_shutdown_flag() {
        let input_closed = Arc::new(AtomicBool::new(false));
        let mut reader = MonitoredInput {
            inner: std::io::Cursor::new(vec![1, 2]),
            input_closed: Arc::clone(&input_closed),
        };

        let mut empty = [];
        let mut empty_buffer = ReadBuf::new(&mut empty);
        poll_fn(|context| Pin::new(&mut reader).poll_read(context, &mut empty_buffer))
            .await
            .unwrap();
        assert!(!input_closed.load(Ordering::SeqCst));
        assert_eq!(read_once(&mut reader).await.unwrap(), 2);
        assert!(!input_closed.load(Ordering::SeqCst));
        assert_eq!(read_once(&mut reader).await.unwrap(), 0);
        assert!(input_closed.load(Ordering::SeqCst));
    }
}
