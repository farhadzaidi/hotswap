//! Work that runs beside the loop for longer than a handler should hold it, such as stopping a session and
//! watching it start again. A task owns what it needs, including any responder that waits on it, and ends
//! with what it found. The loop handles that like an event, checking the state again before it acts.

use std::future::{Future, poll_fn};
use std::pin::Pin;
use std::task::Poll;

use crate::remote::{MovesDone, RemoveDone, Restarted};

/// What a task found when it ended.
pub(crate) enum TaskDone {
    Moves(Box<MovesDone>),
    Restarted(Box<Restarted>),
    Removed(Box<RemoveDone>),
}

type Task = Pin<Box<dyn Future<Output = TaskDone>>>;

/// The tasks that run now. They run on the loop's own task, so they needn't be `Send`.
#[derive(Default)]
pub(crate) struct Tasks(Vec<Task>);

impl Tasks {
    pub(crate) fn spawn(&mut self, task: impl Future<Output = TaskDone> + 'static) {
        self.0.push(Box::pin(task));
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// What the next task to end found. While no task runs, this never returns.
    pub(crate) async fn next(&mut self) -> TaskDone {
        poll_fn(|cx| {
            for index in 0..self.0.len() {
                if let Poll::Ready(done) = self.0[index].as_mut().poll(cx) {
                    drop(self.0.swap_remove(index));
                    return Poll::Ready(done);
                }
            }
            Poll::Pending
        })
        .await
    }
}
