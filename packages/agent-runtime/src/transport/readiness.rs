use std::{
    sync::{Arc, Mutex, mpsc},
    task::Waker,
};

#[derive(Clone, Default)]
pub(crate) struct Readiness(Arc<Mutex<Option<Waker>>>);

impl Readiness {
    pub(crate) fn register(&self, waker: &Waker) {
        let mut slot = self.0.lock().unwrap();
        if slot
            .as_ref()
            .is_none_or(|current| !current.will_wake(waker))
        {
            *slot = Some(waker.clone());
            drop(slot);
            waker.wake_by_ref();
        }
    }

    pub(crate) fn notify(&self) {
        let waker = self.0.lock().unwrap().clone();
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    pub(crate) fn publish<T>(
        &self,
        sender: &mpsc::SyncSender<T>,
        value: T,
    ) -> Result<(), mpsc::SendError<T>> {
        sender.send(value)?;
        self.notify();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::task::Wake;

    struct ChannelWake(mpsc::Sender<()>);

    impl Wake for ChannelWake {
        fn wake(self: Arc<Self>) {
            let _ = self.0.send(());
        }
    }

    #[test]
    fn wakes_for_already_buffered_and_subsequent_input() {
        let ready = Readiness::default();
        let (tx, rx) = mpsc::sync_channel(2);
        ready.publish(&tx, "before registration").unwrap();

        let (wake_tx, wake_rx) = mpsc::channel();
        let waker = Waker::from(Arc::new(ChannelWake(wake_tx)));
        ready.register(&waker);
        wake_rx
            .try_recv()
            .expect("registration wakes for buffered records");
        assert_eq!(rx.try_recv().unwrap(), "before registration");

        ready.register(&waker);
        assert_eq!(wake_rx.try_recv(), Err(mpsc::TryRecvError::Empty));
        ready.publish(&tx, "after registration").unwrap();
        wake_rx
            .try_recv()
            .expect("producer wakes the registered owner");
        assert_eq!(rx.try_recv().unwrap(), "after registration");
    }
}
