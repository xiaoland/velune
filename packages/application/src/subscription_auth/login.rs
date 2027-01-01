use super::*;

pub(crate) struct Login {
    home: PathBuf,
    credential_id: String,
    committed: bool,
    cancelled: Arc<AtomicBool>,
    result: mpsc::Receiver<Result<(), String>>,
    finished: bool,
    url: Option<String>,
}
impl Login {
    pub(crate) fn start(home: PathBuf, id: String, generation: u64) -> Result<Self, crate::Error> {
        let listener = TcpListener::bind("127.0.0.1:1455").map_err(|_| {
            crate::Error::invalid("登录回调端口 1455 已被占用；请结束其他登录后重试。")
        })?;
        listener.set_nonblocking(true)?;
        let mut random = [0u8; 64];
        getrandom::fill(&mut random).map_err(|_| crate::Error::invalid("无法生成登录随机数"))?;
        let verifier = URL_SAFE_NO_PAD.encode(random);
        use sha2::Digest;
        let challenge = URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(verifier.as_bytes()));
        getrandom::fill(&mut random).map_err(|_| crate::Error::invalid("无法生成登录随机数"))?;
        let state = URL_SAFE_NO_PAD.encode(random);
        let mut url = url::Url::parse(&format!("{ISSUER}/oauth/authorize"))
            .map_err(|_| crate::Error::invalid("登录地址"))?;
        url.query_pairs_mut().extend_pairs([
            ("response_type", "code"),
            ("client_id", CLIENT_ID),
            ("redirect_uri", CALLBACK),
            ("scope", "openid profile email offline_access"),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
            ("id_token_add_organizations", "true"),
            ("codex_cli_simplified_flow", "true"),
            ("state", &state),
            ("originator", "codex_cli_rs"),
        ]);
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancel = Arc::clone(&cancelled);
        let (send, result) = mpsc::channel();
        let worker_home = home.clone();
        let worker_id = id.clone();
        std::thread::spawn(move || {
            let result = login_worker(
                listener,
                &cancel,
                &state,
                &verifier,
                &worker_home,
                &worker_id,
                generation,
            )
            .map_err(|_| "订阅登录未完成；请重试。".to_owned());
            if send.send(result).is_err() {
                let _ = remove(&worker_home, &worker_id);
            }
        });
        Ok(Self {
            home,
            credential_id: id,
            committed: false,
            cancelled,
            result,
            finished: false,
            url: Some(url.into()),
        })
    }
    pub(crate) fn credential_id(&self) -> &str {
        &self.credential_id
    }
    pub(crate) fn commit(&mut self) {
        self.committed = true;
    }
    pub(crate) fn is_running(&self) -> bool {
        !self.finished
    }
    pub(crate) fn cancel(&mut self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }
    pub(crate) fn poll(&mut self) -> LoginProgress {
        let mut events = Vec::new();
        if let Some(url) = self.url.take() {
            events.push(AuthenticationEvent::notify(AuthenticationNotification {
                kind: "url".into(),
                id: None,
                text: None,
                url: Some(url),
                instructions: Some("在浏览器中选择此提供商对应的 ChatGPT 账户。".into()),
                user_code: None,
                verification_uri: None,
                poll_interval_seconds: None,
                expires_at_unix_ms: None,
            }));
        }
        match self.result.try_recv() {
            Ok(result) => {
                self.finished = true;
                let result = if self.cancelled.load(Ordering::SeqCst) {
                    Err("登录已取消".into())
                } else {
                    result
                };
                events.push(match result {
                    Ok(()) => AuthenticationEvent::result(true, None, false),
                    Err(error) => AuthenticationEvent::result(
                        false,
                        Some(error),
                        self.cancelled.load(Ordering::SeqCst),
                    ),
                });
            }
            Err(mpsc::TryRecvError::Disconnected) if !self.finished => {
                self.finished = true;
                events.push(AuthenticationEvent::result(
                    false,
                    Some("登录进程已结束".into()),
                    false,
                ));
            }
            _ => {}
        }
        LoginProgress {
            running: !self.finished,
            events,
        }
    }
}
impl Drop for Login {
    fn drop(&mut self) {
        self.cancel();
        if !self.committed {
            let _ = remove(&self.home, &self.credential_id);
        }
    }
}
fn login_worker(
    listener: TcpListener,
    cancel: &AtomicBool,
    state: &str,
    verifier: &str,
    home: &Path,
    id: &str,
    generation: u64,
) -> Result<(), CredentialResolutionError> {
    let deadline = std::time::Instant::now() + Duration::from_secs(300);
    while std::time::Instant::now() < deadline && !cancel.load(Ordering::SeqCst) {
        let (mut stream, _) = match listener.accept() {
            Ok(pair) => pair,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
            Err(_) => return Err(failure()),
        };
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .map_err(|_| failure())?;
        stream
            .set_write_timeout(Some(Duration::from_secs(2)))
            .map_err(|_| failure())?;
        let mut request = Vec::new();
        let read_deadline = (std::time::Instant::now() + Duration::from_secs(2)).min(deadline);
        while request.len() < 8192
            && std::time::Instant::now() < read_deadline
            && !cancel.load(Ordering::SeqCst)
        {
            let mut byte = [0u8; 1];
            stream
                .set_read_timeout(Some(
                    read_deadline
                        .saturating_duration_since(std::time::Instant::now())
                        .max(Duration::from_millis(1)),
                ))
                .map_err(|_| failure())?;
            match stream.read(&mut byte) {
                Ok(1) => {}
                _ => break,
            }
            request.push(byte[0]);
            if request.ends_with(b"\r\n\r\n") {
                break;
            }
        }
        if !request.ends_with(b"\r\n\r\n") {
            continue;
        }
        let first = std::str::from_utf8(&request)
            .ok()
            .and_then(|s| s.lines().next())
            .unwrap_or("");
        let mut parts = first.split_whitespace();
        let url = if parts.next() == Some("GET") {
            parts
                .next()
                .and_then(|s| url::Url::parse(&format!("http://localhost{s}")).ok())
        } else {
            None
        };
        let Some(url) = url.filter(|u| u.path() == "/auth/callback") else {
            let _ = stream.write_all(
                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
            continue;
        };
        let query: std::collections::BTreeMap<_, _> = url.query_pairs().into_owned().collect();
        if query.get("state").map(String::as_str) != Some(state) {
            let _ = stream.write_all(
                b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
            continue;
        }
        let code = query
            .get("code")
            .filter(|v| nonempty(v))
            .ok_or_else(failure)?;
        if query.contains_key("error") || cancel.load(Ordering::SeqCst) {
            return Err(failure());
        }
        let tokens = runtime()?.block_on(exchange(&[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", CALLBACK),
            ("client_id", CLIENT_ID),
            ("code_verifier", verifier),
        ]))?;
        let session = merge(tokens, None, generation)?;
        let (path, _lock) = lock(home, id)?;
        if cancel.load(Ordering::SeqCst) {
            return Err(failure());
        }
        write(&path, &session)?;
        let body = "登录完成，可关闭此页面并返回 Velune。";
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        return Ok(());
    }
    Err(failure())
}
