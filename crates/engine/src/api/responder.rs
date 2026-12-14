//! Where a request's messages go: a bounded queue for each client, which the engine never waits on.

use hotswap_protocol::reply::{self as api_reply, DaemonMessage, Outcome};
use tokio::sync::mpsc;
use tokio::sync::mpsc::error::TrySendError;

use crate::answer::Progress;

/// How many messages can wait for one client. A unary request never comes near it: its answer is a single
/// message, after a little progress. A subscription that falls this far behind is ended.
const RESPONDER_CAPACITY: usize = 256;

/// Where a request's messages go, in order, and when it ends. The engine only offers a message and never
/// waits for the client, so a slow client can't hold the loop. A handler that can't answer yet keeps the
/// responder in a timer, and a subscription keeps it among the subscribers; the loop carries on
/// with other events meanwhile.
#[derive(Debug)]
pub struct Responder(mpsc::Sender<DaemonMessage>);

/// Where a request's messages arrive. It ends once the engine has dropped the responder.
pub type Responses = mpsc::Receiver<DaemonMessage>;

/// Why a message wasn't queued for its client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Unsent {
    /// The client fell so far behind that its queue is full.
    Full,
    /// The client went away.
    Closed,
}

impl Responder {
    /// A responder, and where its messages arrive.
    pub fn new() -> (Self, Responses) {
        let (sender, receiver) = mpsc::channel(RESPONDER_CAPACITY);
        (Self(sender), receiver)
    }

    /// Sends where the request stands, before its result.
    pub(crate) fn progress(&self, progress: Progress) {
        let progress = match progress {
            Progress::Settling { until } => api_reply::Progress::Settling { until: until.into() },
            Progress::Waiting { until, back_at } => api_reply::Progress::Waiting {
                until: until.into(),
                back_at: back_at.into(),
            },
        };
        // Progress is only news: a client that went away needs none, and a unary request never fills
        // the queue.
        let _ = self.offer(DaemonMessage::Progress { progress });
    }

    /// Sends the request's result or error, its last message.
    pub(super) fn finish(self, message: DaemonMessage) {
        // A client that went away needs no answer, and an answer always finds room in the queue.
        let _ = self.offer(message);
    }

    /// Answers a `daemon.shutdown`, which reaches the loop apart from other requests.
    pub(crate) fn shutting_down(self) {
        self.finish(DaemonMessage::Result {
            result: Outcome::ShuttingDown,
        });
    }

    /// Queues a message for the client, or says why it can't.
    pub(super) fn offer(&self, message: DaemonMessage) -> Result<(), Unsent> {
        self.0.try_send(message).map_err(|error| match error {
            TrySendError::Full(_) => Unsent::Full,
            TrySendError::Closed(_) => Unsent::Closed,
        })
    }

    /// Whether the client has gone away, such as a hook whose session ended while its answer waited.
    pub(crate) fn is_closed(&self) -> bool {
        self.0.is_closed()
    }

    /// Returns once the client has gone away. It keeps a handle of its own on the channel, so it can be kept
    /// beside the responder; the connection ends only once both are dropped.
    pub(crate) fn closed(&self) -> impl Future<Output = ()> + 'static {
        let sender = self.0.clone();
        async move { sender.closed().await }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn progress_arrives_before_the_final_answer_and_then_the_queue_closes() {
        let (responder, mut responses) = Responder::new();
        let until = "2026-11-07T12:00:00Z".parse::<jiff::Timestamp>().unwrap();
        responder.progress(Progress::Settling { until });
        responder.shutting_down();

        assert_eq!(
            responses.recv().await,
            Some(DaemonMessage::Progress {
                progress: api_reply::Progress::Settling { until: until.into() },
            })
        );
        assert_eq!(
            responses.recv().await,
            Some(DaemonMessage::Result {
                result: Outcome::ShuttingDown,
            })
        );
        assert_eq!(responses.try_recv(), Err(mpsc::error::TryRecvError::Disconnected));
    }
}
