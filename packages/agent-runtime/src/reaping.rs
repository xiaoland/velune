//! Transfer a blocking resource release out of an application owner step.
use std::cell::RefCell;

pub type Work = Box<dyn FnOnce() + Send>;

thread_local! {
    static CAPTURE: RefCell<Option<Vec<Work>>> = const { RefCell::new(None) };
}

pub(crate) fn collecting() -> bool {
    CAPTURE.with_borrow(Option::is_some)
}

pub struct Capture(Option<Vec<Work>>);

impl Capture {
    pub fn start() -> Self {
        Self(CAPTURE.replace(Some(Vec::new())))
    }

    pub fn finish(self) -> Vec<Work> {
        CAPTURE.with_borrow_mut(|capture| std::mem::take(capture.as_mut().unwrap()))
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        let remaining = CAPTURE.replace(self.0.take());
        if let Some(work) = remaining {
            for release in work {
                defer(release);
            }
        }
    }
}

pub fn collect<T>(run: impl FnOnce() -> T) -> (T, Vec<Work>) {
    let capture = Capture::start();
    let result = run();
    (result, capture.finish())
}

pub(crate) fn ordered<T>(run: impl FnOnce() -> T) -> T {
    let _capture = Capture(CAPTURE.take());
    run()
}

pub fn defer(run: impl FnOnce() + Send + 'static) {
    let mut run = Some(run);
    CAPTURE.with_borrow_mut(|capture| {
        if let Some(capture) = capture {
            capture.push(Box::new(run.take().unwrap()));
        }
    });
    if let Some(run) = run {
        run();
    }
}
