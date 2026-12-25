//! A bounded queue has a single owner to wake when space becomes available.
//! The reader never blocks on the owner. Independent producers (e.g. the
//! network broker) may still use their own clone of the original SyncSender.
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc::{SyncSender, TrySendError},
    Arc,
};

#[derive(Default, Clone)]
pub struct WriteSignal(Arc<AtomicBool>);

impl WriteSignal {
    pub fn try_send<T>(&self, sender: &SyncSender<T>, value: T) -> Result<(), TrySendError<T>> {
        match sender.try_send(value) {
            Err(TrySendError::Full(value)) => {
                // A slot may have opened between Full and arming the signal.
                // Retry once after arming, keeping a pending wake on success.
                self.0.store(true, Ordering::Release);
                sender.try_send(value)
            }
            other => other,
        }
    }

    /// Call immediately after dequeue, before a potentially slow write.
    pub fn take(&self) -> bool {
        self.0.swap(false, Ordering::AcqRel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::sync_channel;

    #[test]
    fn writer_wakes_once_per_saturation_and_never_loses_a_slot() {
        let (tx, rx) = sync_channel(1);
        let signal = WriteSignal::default();
        let consumer = signal.clone();
        for i in 0..100 {
            signal.try_send(&tx, i).unwrap();
            assert_eq!(rx.recv().unwrap(), i);
            assert!(!consumer.take());
        }
        signal.try_send(&tx, 1).unwrap();
        for i in 2..5 {
            assert_eq!(signal.try_send(&tx, i), Err(TrySendError::Full(i)));
        }
        assert_eq!(rx.recv().unwrap(), 1);
        assert!(consumer.take());
        assert!(!consumer.take());
        drop(rx);
        assert_eq!(signal.try_send(&tx, 2), Err(TrySendError::Disconnected(2)));
        assert!(!consumer.take());
    }
}
