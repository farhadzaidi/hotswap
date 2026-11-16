//! Running several port calls at once, so a list takes about as long as its slowest usage read.

use std::future::{Future, poll_fn};
use std::pin::Pin;
use std::task::Poll;

/// Waits for every future and returns their outputs in order. They run on the current task, so they
/// needn't be `Send` or `'static` and may borrow the ports.
pub(crate) async fn join_all<F: Future>(futures: impl IntoIterator<Item = F>) -> Vec<F::Output> {
    let mut futures: Vec<Pin<Box<F>>> = futures.into_iter().map(Box::pin).collect();
    let mut outputs: Vec<Option<F::Output>> = futures.iter().map(|_| None).collect();
    poll_fn(|cx| {
        let mut pending = false;
        for (future, output) in futures.iter_mut().zip(&mut outputs) {
            if output.is_none() {
                match future.as_mut().poll(cx) {
                    Poll::Ready(value) => *output = Some(value),
                    Poll::Pending => pending = true,
                }
            }
        }
        if pending { Poll::Pending } else { Poll::Ready(()) }
    })
    .await;
    outputs.into_iter().flatten().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn outputs_come_back_in_the_order_of_the_futures() {
        let (first, second) = (tokio::sync::oneshot::channel(), tokio::sync::oneshot::channel());
        let (send_first, receive_first) = first;
        let (send_second, receive_second) = second;
        let waiting = join_all([receive_first, receive_second]);
        send_second.send(2).unwrap();
        send_first.send(1).unwrap();
        let outputs: Vec<i32> = waiting.await.into_iter().map(Result::unwrap).collect();
        assert_eq!(outputs, [1, 2]);
    }
}
