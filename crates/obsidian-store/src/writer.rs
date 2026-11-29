// SPDX-License-Identifier: Apache-2.0

//! The store writer: saves events in batches, on its own task.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::{NewEvent, Store};

/// Most events written in one transaction.
const MAX_BATCH: usize = 1_000;
/// Longest an event waits before its batch is written.
const MAX_DELAY: Duration = Duration::from_millis(250);

/// What the writer is sent.
#[derive(Debug)]
pub enum WriterInput {
    /// Store this event.
    Event(NewEvent),
    /// Delete everything stored so far (a replay started over).
    Clear,
}

/// Writer counters.
#[derive(Debug, Default)]
pub struct WriterStats {
    /// Events saved.
    pub written: AtomicU64,
    /// Events lost because a write failed.
    pub failed: AtomicU64,
}

/// Starts the writer. It runs until the channel closes, then writes what's
/// left and stops.
pub fn spawn_writer(
    store: Store,
    mut inputs: mpsc::Receiver<WriterInput>,
    stats: Arc<WriterStats>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut batch = Vec::with_capacity(MAX_BATCH);
        loop {
            // Wait for the first event of a batch, then collect more for a while.
            let Some(first) = inputs.recv().await else {
                break;
            };
            let deadline = Instant::now() + MAX_DELAY;
            let mut clear = false;
            let mut closed = false;
            match first {
                WriterInput::Event(event) => batch.push(event),
                WriterInput::Clear => clear = true,
            }
            while !clear && batch.len() < MAX_BATCH {
                match tokio::time::timeout_at(deadline, inputs.recv()).await {
                    Ok(Some(WriterInput::Event(event))) => batch.push(event),
                    Ok(Some(WriterInput::Clear)) => clear = true,
                    Ok(None) => {
                        closed = true;
                        break;
                    }
                    Err(_) => break,
                }
            }
            write(&store, &mut batch, &stats).await;
            if clear && let Err(err) = store.clear().await {
                tracing::warn!("couldn't clear the history: {err:#}");
            }
            if closed {
                break;
            }
        }
        write(&store, &mut batch, &stats).await;
    })
}

async fn write(store: &Store, batch: &mut Vec<NewEvent>, stats: &WriterStats) {
    if batch.is_empty() {
        return;
    }
    match store.insert(batch).await {
        Ok(()) => stats
            .written
            .fetch_add(batch.len() as u64, Ordering::Relaxed),
        Err(err) => {
            tracing::warn!("couldn't save {} events: {err:#}", batch.len());
            stats
                .failed
                .fetch_add(batch.len() as u64, Ordering::Relaxed)
        }
    };
    batch.clear();
}
