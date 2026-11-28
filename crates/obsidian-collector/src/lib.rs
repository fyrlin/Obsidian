// SPDX-License-Identifier: Apache-2.0

//! The event collector: loads the eBPF probes into the kernel, reads their
//! events from the ring buffer and decodes them into [`RawEvent`]s. Also scans
//! `/proc` for processes that were already running.
//!
//! This is the only crate that talks to the kernel, so it's Linux-only.

#![deny(unsafe_code)]

mod bpf;
mod clock;
mod decode;
pub mod procfs;
pub mod replay;

use std::mem::MaybeUninit;
use std::os::unix::ffi::OsStrExt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Context, anyhow};
use libbpf_rs::skel::{OpenSkel, SkelBuilder};
use libbpf_rs::{Link, MapCore, MapFlags, RingBufferBuilder};
use obsidian_core::{ByteString, RawEvent};

pub use clock::BootClock;
pub use decode::{DecodeError, MAX_ARGS_LEN, decode};

/// How long one ring buffer poll waits for events. This is also how quickly
/// the collector notices it should stop.
const POLL_TIMEOUT: Duration = Duration::from_millis(100);
/// How often the kernel's drop counter is read.
const DROP_COUNTER_INTERVAL: Duration = Duration::from_secs(1);

/// Event counters, updated live by the collector thread.
#[derive(Debug, Default)]
pub struct CollectorStats {
    received: AtomicU64,
    kernel_dropped: AtomicU64,
    channel_dropped: AtomicU64,
    decode_errors: AtomicU64,
}

/// A copy of the counters at one moment.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StatsSnapshot {
    /// Events read from the ring buffer.
    pub received: u64,
    /// Events lost in the kernel because the ring buffer was full.
    pub kernel_dropped: u64,
    /// Events decoded but not accepted by the next stage (it was full).
    pub channel_dropped: u64,
    /// Records that couldn't be decoded.
    pub decode_errors: u64,
}

impl CollectorStats {
    /// Reads all counters.
    pub fn snapshot(&self) -> StatsSnapshot {
        StatsSnapshot {
            received: self.received.load(Ordering::Relaxed),
            kernel_dropped: self.kernel_dropped.load(Ordering::Relaxed),
            channel_dropped: self.channel_dropped.load(Ordering::Relaxed),
            decode_errors: self.decode_errors.load(Ordering::Relaxed),
        }
    }
}

/// Whether one probe could be attached.
#[derive(Clone, Debug)]
pub struct ProbeStatus {
    /// The probe's name, e.g. `sched_process_exec`.
    pub name: &'static str,
    /// The error, if attaching it failed.
    pub error: Option<String>,
}

/// A running collector. Dropping it detaches the probes.
pub struct Collector {
    stop: Arc<AtomicBool>,
    stats: Arc<CollectorStats>,
    probes: Vec<ProbeStatus>,
    thread: Option<JoinHandle<()>>,
}

impl Collector {
    /// Loads and attaches the probes, then starts reading events on a
    /// dedicated thread.
    ///
    /// Every decoded event is passed to `sink`, which must not block. It
    /// returns `false` if it couldn't take the event (for example because a
    /// channel is full); the event is then counted as dropped.
    ///
    /// Fails if the probes can't be loaded, usually because of missing
    /// privileges. If only some probes fail to attach, the collector still
    /// starts and [`Collector::probes`] reports which ones failed.
    pub fn start<F>(sink: F) -> anyhow::Result<Self>
    where
        F: FnMut(RawEvent) -> bool + Send + 'static,
    {
        let stop = Arc::new(AtomicBool::new(false));
        let stats = Arc::new(CollectorStats::default());
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);

        let thread = thread::Builder::new().name("collector".into()).spawn({
            let stop = Arc::clone(&stop);
            let stats = Arc::clone(&stats);
            move || run(sink, &stop, &stats, ready_tx)
        })?;

        match ready_rx.recv() {
            Ok(Ok(probes)) => Ok(Self {
                stop,
                stats,
                probes,
                thread: Some(thread),
            }),
            Ok(Err(err)) => {
                let _ = thread.join();
                Err(err)
            }
            Err(_) => {
                let _ = thread.join();
                Err(anyhow!("the collector thread stopped unexpectedly"))
            }
        }
    }

    /// Which probes are attached.
    pub fn probes(&self) -> &[ProbeStatus] {
        &self.probes
    }

    /// The live event counters.
    pub fn stats(&self) -> &Arc<CollectorStats> {
        &self.stats
    }

    /// Stops reading events and detaches the probes.
    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Collector {
    fn drop(&mut self) {
        self.shutdown();
    }
}

type Ready = mpsc::SyncSender<anyhow::Result<Vec<ProbeStatus>>>;

/// The collector thread. The loaded programs borrow memory owned by this
/// stack frame, so loading, polling and cleanup all happen here.
fn run<F>(mut sink: F, stop: &AtomicBool, stats: &CollectorStats, ready: Ready)
where
    F: FnMut(RawEvent) -> bool,
{
    let mut object = MaybeUninit::uninit();
    let skel = match load(&mut object) {
        Ok(skel) => skel,
        Err(err) => {
            let _ = ready.send(Err(err));
            return;
        }
    };

    let progs = &skel.progs;
    let attempts: [(&'static str, libbpf_rs::Result<Link>); 3] = [
        ("sched_process_fork", progs.handle_fork.attach()),
        ("sched_process_exec", progs.handle_exec.attach()),
        ("sched_process_exit", progs.handle_exit.attach()),
    ];
    let mut links = Vec::new();
    let mut probes = Vec::new();
    for (name, result) in attempts {
        match result {
            Ok(link) => {
                links.push(link);
                probes.push(ProbeStatus { name, error: None });
            }
            Err(err) => probes.push(ProbeStatus {
                name,
                error: Some(err.to_string()),
            }),
        }
    }
    if links.is_empty() {
        let _ = ready.send(Err(anyhow!("none of the probes could be attached")));
        return;
    }

    let clock = BootClock::new();
    let builder = RingBufferBuilder::new();
    let callback = |data: &[u8]| {
        stats.received.fetch_add(1, Ordering::Relaxed);
        match decode(data, &clock) {
            Ok(mut event) => {
                resolve_relative_exe(&mut event);
                if !sink(event) {
                    stats.channel_dropped.fetch_add(1, Ordering::Relaxed);
                }
            }
            Err(_) => {
                stats.decode_errors.fetch_add(1, Ordering::Relaxed);
            }
        }
        0
    };
    let ring = match open_ring_buffer(builder, &skel.maps.events, callback) {
        Ok(ring) => ring,
        Err(err) => {
            let _ = ready.send(Err(anyhow!(err).context("couldn't open the ring buffer")));
            return;
        }
    };

    if ready.send(Ok(probes)).is_err() {
        return;
    }

    let mut last_drop_check = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        // An interrupted poll (EINTR) isn't a problem; just poll again.
        let _ = ring.poll(POLL_TIMEOUT);
        if last_drop_check.elapsed() >= DROP_COUNTER_INTERVAL {
            last_drop_check = Instant::now();
            if let Some(dropped) = read_kernel_drops(&skel.maps.dropped) {
                stats.kernel_dropped.store(dropped, Ordering::Relaxed);
            }
        }
    }
    // Deliver what's already in the buffer before detaching.
    let _ = ring.consume();
    drop(links);
}

fn load(object: &mut MaybeUninit<libbpf_rs::OpenObject>) -> anyhow::Result<bpf::ProcessSkel<'_>> {
    libbpf_rs::set_print(Some((libbpf_rs::PrintLevel::Debug, log_libbpf)));
    let open = bpf::ProcessSkelBuilder::default()
        .open(object)
        .context("couldn't open the eBPF programs")?;
    open.load().map_err(|err| {
        let hint = if err.kind() == libbpf_rs::ErrorKind::PermissionDenied {
            "\nLoading eBPF programs needs root, or the CAP_BPF and CAP_PERFMON capabilities. Try running with sudo."
        } else {
            "\nRun with RUST_LOG=libbpf=debug for the kernel's full explanation."
        };
        anyhow!("couldn't load the eBPF programs into the kernel: {err}{hint}")
    })
}

fn open_ring_buffer<'a>(
    mut builder: RingBufferBuilder<'a, 'a>,
    map: &'a dyn MapCore,
    callback: impl FnMut(&[u8]) -> i32 + 'a,
) -> libbpf_rs::Result<libbpf_rs::RingBuffer<'a>> {
    builder.add(map, callback)?;
    builder.build()
}

/// Sends libbpf's own messages to the log. They repeat our errors in more
/// detail (such as the verifier's explanation of a rejected program), so they
/// are only shown when asked for.
fn log_libbpf(level: libbpf_rs::PrintLevel, message: String) {
    let message = message.trim_end();
    match level {
        libbpf_rs::PrintLevel::Debug => tracing::trace!(target: "libbpf", "{message}"),
        _ => tracing::debug!(target: "libbpf", "{message}"),
    }
}

/// Sums the per-CPU drop counters.
fn read_kernel_drops(map: &dyn MapCore) -> Option<u64> {
    let values = map
        .lookup_percpu(&0u32.to_ne_bytes(), MapFlags::ANY)
        .ok()??;
    Some(
        values
            .iter()
            .filter_map(|v| v.as_slice().try_into().ok().map(u64::from_ne_bytes))
            .sum(),
    )
}

/// `execve()` can be given a relative path like `./run.sh`. If so, look up the
/// full path of the program the process is now running.
fn resolve_relative_exe(event: &mut RawEvent) {
    if let RawEvent::Exec(e) = event
        && !e.filename.as_bytes().starts_with(b"/")
        && let Ok(path) = std::fs::read_link(format!("/proc/{}/exe", e.pid))
    {
        e.filename = ByteString::new(path.as_os_str().as_bytes());
    }
}
