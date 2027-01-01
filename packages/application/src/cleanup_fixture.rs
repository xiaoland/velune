use std::collections::VecDeque;
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use tracing::{Event, Metadata, Subscriber, dispatcher, field, span};

type Gate = (mpsc::Sender<()>, mpsc::Receiver<()>);

#[derive(Clone, Default)]
pub(crate) struct CleanupFixture(Arc<Mutex<VecDeque<Gate>>>);

impl CleanupFixture {
    pub(crate) fn observe(&self) -> dispatcher::DefaultGuard {
        // A single registered dispatch lets the first thread at a callsite
        // cache its own interest. Keep a silent dispatch registered so calls
        // from other tests cannot disable this scoped observer's events.
        static SILENT: OnceLock<dispatcher::Dispatch> = OnceLock::new();
        SILENT.get_or_init(|| {
            dispatcher::Dispatch::new(tracing::subscriber::NoSubscriber::default())
        });
        dispatcher::set_default(&dispatcher::Dispatch::new(self.clone()))
    }

    pub(crate) fn hold(&self) -> (mpsc::Receiver<()>, mpsc::Sender<()>) {
        let (entered, entry) = mpsc::channel();
        let (release, released) = mpsc::channel();
        self.0.lock().unwrap().push_back((entered, released));
        (entry, release)
    }
}

impl Subscriber for CleanupFixture {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.is_event()
            && metadata.target() == "velune_application"
            && metadata.fields().field("operation").is_some()
    }

    fn event(&self, event: &Event<'_>) {
        struct Operation {
            cleanup: bool,
            on_worker: bool,
        }
        impl field::Visit for Operation {
            fn record_debug(&mut self, _: &field::Field, _: &dyn std::fmt::Debug) {}
            fn record_str(&mut self, field: &field::Field, value: &str) {
                if field.name() == "operation" {
                    self.cleanup = value == "native_cleanup";
                } else if field.name() == "phase" {
                    self.on_worker = value == "execution_queue";
                }
            }
        }
        let mut operation = Operation {
            cleanup: false,
            on_worker: false,
        };
        event.record(&mut operation);
        if operation.cleanup && operation.on_worker {
            let gate = self.0.lock().unwrap().pop_front();
            if let Some((entered, release)) = gate {
                let _ = entered.send(());
                let _ = release.recv();
            }
        }
    }

    fn new_span(&self, _: &span::Attributes<'_>) -> span::Id {
        span::Id::from_u64(1)
    }

    fn record(&self, _: &span::Id, _: &span::Record<'_>) {}
    fn record_follows_from(&self, _: &span::Id, _: &span::Id) {}
    fn enter(&self, _: &span::Id) {}
    fn exit(&self, _: &span::Id) {}
}
