//! The queue of each target: one job runs at a time, the others wait.
//!
//! A request takes a [`Ticket`] when it arrives. The ticket holds a place in the queue while the
//! request sends its image and waits for the board. The number of tickets of a target is
//! bounded. The board itself is a semaphore with one permit. A request asks for the permit once
//! its whole image has arrived, and a tokio semaphore gives its permits in the order of the
//! requests: the jobs run in the order in which their images arrived, not in the order in which
//! the requests arrived.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// The queue of one target.
#[derive(Debug)]
pub struct Queue {
    board: Arc<Semaphore>,
    pending: Arc<AtomicUsize>,
    length: usize,
}

/// A place in the queue. Dropping it frees the place.
#[derive(Debug)]
pub struct Ticket {
    pending: Arc<AtomicUsize>,
}

impl Drop for Ticket {
    fn drop(&mut self) {
        self.pending.fetch_sub(1, Ordering::AcqRel);
    }
}

impl Queue {
    /// A queue that holds at most `length` requests before they run.
    pub fn new(length: usize) -> Queue {
        Queue {
            board: Arc::new(Semaphore::new(1)),
            pending: Arc::new(AtomicUsize::new(0)),
            length,
        }
    }

    /// A place in the queue, or `None` when the queue is full.
    pub fn enter(&self) -> Option<Ticket> {
        let mut pending = self.pending.load(Ordering::Acquire);
        loop {
            if pending >= self.length {
                return None;
            }
            match self.pending.compare_exchange_weak(
                pending,
                pending + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    return Some(Ticket {
                        pending: Arc::clone(&self.pending),
                    });
                }
                Err(current) => pending = current,
            }
        }
    }

    /// Wait for the board, after the requests that asked before. The ticket frees its place
    /// once the board is given.
    pub async fn wait(&self, ticket: Ticket) -> Option<OwnedSemaphorePermit> {
        let permit = Arc::clone(&self.board).acquire_owned().await.ok();
        drop(ticket);
        permit
    }

    /// Whether a job runs on the board.
    pub fn busy(&self) -> bool {
        self.board.available_permits() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded() {
        let queue = Queue::new(2);
        let first = queue.enter().unwrap();
        let _second = queue.enter().unwrap();
        assert!(queue.enter().is_none());
        drop(first);
        assert!(queue.enter().is_some());
    }

    #[tokio::test]
    async fn first_in_first_out() {
        let queue = Arc::new(Queue::new(4));
        let running = queue.wait(queue.enter().unwrap()).await.unwrap();
        assert!(queue.busy());
        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        for index in 0..3 {
            let queue = Arc::clone(&queue);
            let sender = sender.clone();
            let ticket = queue.enter().unwrap();
            tokio::spawn(async move {
                let permit = queue.wait(ticket).await;
                sender.send(index).unwrap();
                drop(permit);
            });
            // Let the task reach the semaphore before the next one starts.
            tokio::task::yield_now().await;
        }
        drop(running);
        for expected in 0..3 {
            assert_eq!(receiver.recv().await, Some(expected));
        }
    }
}
