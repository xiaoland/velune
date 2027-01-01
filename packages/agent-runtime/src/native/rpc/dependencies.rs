use super::*;

type Step<S> = Box<dyn FnOnce(&mut S) -> Result<Option<Setting<S>>> + Send>;
type Confirm<S> = Box<dyn FnOnce(&mut S, Result<Retained<Value>>) -> Result<()> + Send>;
type Finish<S> = Box<dyn FnOnce(&mut S, Result<()>) -> Result<()> + Send>;

pub(crate) struct Setting<S> {
    request: Request,
    confirm: Confirm<S>,
}

enum Request {
    JsonRpc(Value),
    Claude(Value),
}

enum RequestId {
    JsonRpc(u64),
    Claude(String),
}

impl<S> Setting<S> {
    pub(crate) fn config(
        params: Value,
        confirm: impl FnOnce(&mut S, Result<Retained<Value>>) -> Result<()> + Send + 'static,
    ) -> Self {
        Self {
            request: Request::JsonRpc(params),
            confirm: Box::new(confirm),
        }
    }

    pub(crate) fn claude(
        request: Value,
        confirm: impl FnOnce(&mut S, Result<Retained<Value>>) -> Result<()> + Send + 'static,
    ) -> Self {
        Self {
            request: Request::Claude(request),
            confirm: Box::new(confirm),
        }
    }
}

enum Link<S> {
    Ready(Result<()>),
    Waiting {
        id: RequestId,
        deadline: Instant,
        confirm: Confirm<S>,
    },
}

pub(crate) trait DependencyOwner: Sized {
    fn dependencies(&mut self) -> &mut Option<Dependencies<Self>>;
    fn rpc(&mut self) -> &mut RpcClient;
}

pub(crate) struct Dependencies<S> {
    steps: VecDeque<Step<S>>,
    link: Link<S>,
    finish: Finish<S>,
}

impl<S: DependencyOwner> Dependencies<S> {
    pub(crate) fn next_deadline(&self) -> Option<Instant> {
        match self.link {
            Link::Waiting { deadline, .. } => Some(deadline),
            Link::Ready(_) => None,
        }
    }

    pub(crate) fn new(
        finish: impl FnOnce(&mut S, Result<()>) -> Result<()> + Send + 'static,
    ) -> Self {
        Self {
            steps: VecDeque::new(),
            link: Link::Ready(Ok(())),
            finish: Box::new(finish),
        }
    }

    pub(crate) fn then(
        &mut self,
        step: impl FnOnce(&mut S) -> Result<Option<Setting<S>>> + Send + 'static,
    ) {
        self.steps.push_back(Box::new(step));
    }

    pub(crate) fn start(self, owner: &mut S) -> Result<()> {
        debug_assert!(owner.dependencies().is_none());
        *owner.dependencies() = Some(self);
        Self::advance(owner)
    }

    pub(crate) fn route(owner: &mut S, record: Retained<Value>) -> Option<Retained<Value>> {
        let Some(Link::Waiting { id, .. }) = owner.dependencies().as_ref().map(|chain| &chain.link)
        else {
            return Some(record);
        };
        let response = match id {
            RequestId::JsonRpc(id)
                if record["jsonrpc"] == "2.0"
                    && record.get("method").is_none()
                    && record["id"].as_u64() == Some(*id) =>
            {
                Ok(record)
            }
            RequestId::Claude(id)
                if record["type"] == "control_response"
                    && record["response"]["request_id"] == *id =>
            {
                Ok(record.map(|mut record| record["response"].take()))
            }
            _ => return Some(record),
        };
        let mut chain = owner.dependencies().take().expect("matched dependency");
        let Link::Waiting {
            deadline, confirm, ..
        } = chain.link
        else {
            unreachable!()
        };
        let response = if Instant::now() < deadline {
            response
        } else {
            Err(expired())
        };
        chain.link = Link::Ready(confirm(owner, response));
        *owner.dependencies() = Some(chain);
        None
    }

    pub(crate) fn advance(owner: &mut S) -> Result<()> {
        let Some(mut chain) = owner.dependencies().take() else {
            return Ok(());
        };
        let confirmed = match chain.link {
            Link::Ready(result) => result,
            Link::Waiting {
                deadline, confirm, ..
            } if Instant::now() >= deadline => confirm(owner, Err(expired())),
            Link::Waiting { .. } => {
                *owner.dependencies() = Some(chain);
                return Ok(());
            }
        };
        if let Err(error) = confirmed {
            return (chain.finish)(owner, Err(error));
        }
        while let Some(step) = chain.steps.pop_front() {
            let setting = match step(owner) {
                Ok(Some(setting)) => setting,
                Ok(None) => continue,
                Err(error) => return (chain.finish)(owner, Err(error)),
            };
            let deadline = Instant::now() + CONTROL_TIMEOUT;
            let id = match setting.request {
                Request::JsonRpc(params) => owner
                    .rpc()
                    .enqueue_request("session/set_config_option", &params, deadline)
                    .map(RequestId::JsonRpc),
                Request::Claude(request) => owner
                    .rpc()
                    .enqueue_claude_setting(&request, deadline)
                    .map(RequestId::Claude),
            };
            let id = match id {
                Ok(id) => id,
                Err(error) => return (chain.finish)(owner, Err(error)),
            };
            chain.link = Link::Waiting {
                id,
                deadline,
                confirm: setting.confirm,
            };
            *owner.dependencies() = Some(chain);
            return Ok(());
        }
        (chain.finish)(owner, Ok(()))
    }

    pub(crate) fn wait(
        owner: &mut S,
        build: impl FnOnce(&mut Self),
        handle: impl Fn(&mut S, Retained<Value>) -> Result<()>,
    ) -> Result<()> {
        let mut chain = Self::new(|_, result| result);
        build(&mut chain);
        chain.start(owner)?;
        let outcome = (|| {
            while let Some(Link::Waiting { deadline, .. }) =
                owner.dependencies().as_ref().map(|chain| &chain.link)
            {
                let deadline = *deadline;
                owner.rpc().wait_for_poll(deadline)?;
                for record in owner.rpc().poll()? {
                    if let Some(record) = Self::route(owner, record) {
                        handle(owner, record)?;
                    }
                }
                let done = owner.dependencies().as_ref().is_some_and(|chain| {
                    matches!(chain.link, Link::Ready(_)) && chain.steps.is_empty()
                });
                if !done {
                    owner.rpc().check_failure()?;
                }
                Self::advance(owner)?;
            }
            Ok(())
        })();
        owner.dependencies().take();
        outcome
    }

    pub(crate) fn abort(owner: &mut S, error: Error) {
        if let Some(chain) = owner.dependencies().take() {
            let _ = (chain.finish)(owner, Err(error));
        }
    }
}

fn expired() -> Error {
    Error::with_code("等待设置回执超时", "timeout")
}
