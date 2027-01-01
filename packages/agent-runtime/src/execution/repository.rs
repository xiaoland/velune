use super::*;
use std::io;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepositoryCheckout {
    pub common_dir: PathBuf,
    pub root: PathBuf,
    pub main_root: Option<PathBuf>,
    pub branch: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectoryObservation {
    pub canonical_cwd: PathBuf,
    pub checkout: Option<RepositoryCheckout>,
    pub repository_origin: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RemoteDirectoryObservation {
    canonical_cwd: PathBuf,
    checkout: Option<RepositoryCheckout>,
    git_remote: Option<String>,
}

impl ExecutionTarget {
    pub fn observe_directory(
        &self,
        directory: &Path,
        budget: &ProbeBudget,
    ) -> Result<DirectoryObservation> {
        self.validate_path(directory)?;
        if self.is_local() {
            let canonical_cwd = fs::canonicalize(directory)?;
            if !canonical_cwd.is_dir() {
                return Err(Error::new("工作位置不是目录".into()));
            }
            let checkout = read_checkout(&canonical_cwd).ok().flatten();
            let repository_origin = checkout.as_ref().and_then(|checkout| {
                git_fetch_remote(&checkout.common_dir).and_then(|url| git_origin_key(&url))
            });
            return Ok(DirectoryObservation {
                canonical_cwd,
                checkout,
                repository_origin,
            });
        }
        let bytes = self.remote_request_with_budget(
            &json!({"operation": "observe_directory", "path": directory}),
            budget,
        )?;
        let observed: RemoteDirectoryObservation =
            serde_json::from_slice(&bytes).map_err(|_| Error::new("无法读取执行位置".into()))?;
        Ok(DirectoryObservation {
            canonical_cwd: observed.canonical_cwd,
            checkout: observed.checkout,
            repository_origin: observed.git_remote.as_deref().and_then(git_origin_key),
        })
    }

    pub fn repository_checkout(
        &self,
        directory: &Path,
        budget: &ProbeBudget,
    ) -> Result<Option<RepositoryCheckout>> {
        self.validate_path(directory)?;
        if self.is_local() {
            return Ok(read_checkout(directory)?);
        }
        let bytes = self.remote_request_with_budget(
            &json!({"operation": "repository_checkout", "path": directory}),
            budget,
        )?;
        serde_json::from_slice(&bytes).map_err(|error| Error::new(error.to_string()))
    }
}

fn metadata(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match fs::metadata(path) {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn read_marker(path: &Path) -> io::Result<Option<String>> {
    if !metadata(path)?.is_some_and(|info| info.is_file() && info.len() <= 4096) {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    fs::File::open(path)?.take(4097).read_to_end(&mut bytes)?;
    Ok((bytes.len() <= 4096)
        .then(|| String::from_utf8(bytes).ok())
        .flatten()
        .map(|value| value.trim_end_matches(['\r', '\n']).to_owned()))
}

fn read_checkout(directory: &Path) -> io::Result<Option<RepositoryCheckout>> {
    if !metadata(directory)?.is_some_and(|info| info.is_dir()) {
        return Ok(None);
    }
    let directory = fs::canonicalize(directory)?;
    for root in directory.ancestors() {
        let dot_git = root.join(".git");
        let Some(info) = metadata(&dot_git)? else {
            continue;
        };
        if info.is_dir() {
            return checkout(root, &dot_git, fs::canonicalize(&dot_git)?);
        }
        if info.is_file()
            && let Some(pointer) = read_marker(&dot_git)?
            && let Some(path) = pointer.strip_prefix("gitdir:").map(str::trim_start)
            && !path.is_empty()
        {
            let git_dir = root.join(path);
            if metadata(&git_dir)?.is_some_and(|entry| entry.is_dir()) {
                return checkout(root, &dot_git, fs::canonicalize(git_dir)?);
            }
        }
        return Ok(None);
    }
    Ok(None)
}

fn checkout(
    root: &Path,
    pointer: &Path,
    git_dir: PathBuf,
) -> io::Result<Option<RepositoryCheckout>> {
    let (common_dir, main_root) = match read_marker(&git_dir.join("commondir"))? {
        Some(common) if !common.is_empty() => {
            let common = git_dir.join(common);
            if !metadata(&common)?.is_some_and(|entry| entry.is_dir()) {
                return Ok(None);
            }
            let common_dir = fs::canonicalize(common)?;
            let Some(backlink) = read_marker(&git_dir.join("gitdir"))? else {
                return Ok(None);
            };
            let backlink = git_dir.join(backlink);
            if metadata(&backlink)?.is_none()
                || fs::canonicalize(backlink)? != fs::canonicalize(pointer)?
            {
                return Ok(None);
            }
            (common_dir, None)
        }
        Some(_) => return Ok(None),
        None => (git_dir.clone(), Some(root.to_owned())),
    };
    if !metadata(&common_dir.join("objects"))?.is_some_and(|entry| entry.is_dir()) {
        return Ok(None);
    }
    let branch = read_marker(&git_dir.join("HEAD"))?
        .and_then(|head| head.strip_prefix("ref: refs/heads/").map(str::to_owned))
        .filter(|name| !name.is_empty() && !name.chars().any(char::is_control));
    Ok(Some(RepositoryCheckout {
        common_dir,
        root: root.to_owned(),
        main_root,
        branch,
    }))
}

fn git_fetch_remote(common_dir: &Path) -> Option<String> {
    let config = common_dir.join("config");
    if !metadata(&config)
        .ok()
        .flatten()
        .is_some_and(|info| info.is_file() && info.len() <= 131_072)
    {
        return None;
    }
    let output = velune_process::command("git")
        .args(["config", "--no-includes", "--file"])
        .arg(config)
        .args(["--null", "--get-regexp", "^remote\\..*\\.url$"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let rows = std::str::from_utf8(&output.stdout).ok()?;
    select_fetch_remote(
        rows.split_terminator('\0')
            .filter_map(|row| row.split_once('\n')),
    )
}

fn select_fetch_remote<'a>(
    mut remotes: impl Iterator<Item = (&'a str, &'a str)> + Clone,
) -> Option<String> {
    let mut preferred = remotes
        .clone()
        .filter(|(key, _)| *key == "remote.origin.url");
    if let Some((_, fetch)) = preferred.next() {
        return preferred.next().is_none().then(|| fetch.to_owned());
    }
    let (_, fetch) = remotes.next()?;
    remotes.next().is_none().then(|| fetch.to_owned())
}

fn git_origin_key(remote: &str) -> Option<String> {
    if remote.is_empty() || remote.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return None;
    }
    let (host, port, path) = if remote.contains("://") {
        let url = url::Url::parse(remote).ok()?;
        let scheme = url.scheme();
        if !matches!(scheme, "https" | "http" | "ssh" | "git")
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return None;
        }
        let host = url.host_str()?.to_ascii_lowercase();
        let port = url
            .port()
            .filter(|port| !matches!((scheme, port), ("ssh", 22) | ("git", 9418)));
        (host, port, url.path().to_owned())
    } else {
        let (access, path) = remote.split_once(':')?;
        let host = access.rsplit_once('@').map_or(access, |(_, host)| host);
        if host.is_empty()
            || host.starts_with('.')
            || !host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        {
            return None;
        }
        (host.to_ascii_lowercase(), None, path.to_owned())
    };
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    if path.is_empty()
        || path.contains(['?', '#', '\\', '%'])
        || path.split('/').any(|part| matches!(part, "" | "." | ".."))
    {
        return None;
    }
    let authority = port.map_or(host.clone(), |port| format!("{host}:{port}"));
    Some(format!("{authority}/{path}"))
}

#[cfg(test)]
mod origin_tests {
    use super::*;

    #[test]
    fn default_fetch_urls_canonicalize_without_credentials_and_keep_repository_boundaries() {
        let http = git_origin_key("https://bot:token@Git.example/team/Repo.git");
        let ssh = git_origin_key("git@git.example:team/Repo.git");
        assert_eq!(http.as_deref(), Some("git.example/team/Repo"));
        assert_eq!(http, ssh);
        assert_eq!(http, git_origin_key("ssh://git@git.example:22/team/Repo"));
        assert_ne!(http, git_origin_key("ssh://git@git.example:2222/team/Repo"));
        assert_ne!(http, git_origin_key("https://git.example/team/repo"));
        assert_eq!(
            git_origin_key("https://git.example/team/Repo?token=foo"),
            None
        );
        assert_eq!(git_origin_key("../other:repo"), None);
    }

    #[test]
    fn only_unambiguous_default_fetch_remote_is_observed() {
        let rows = [
            ("remote.upstream.url", "ssh://upstream/team/repo"),
            ("remote.origin.url", "host:team/repo"),
        ];
        assert_eq!(
            select_fetch_remote(rows.into_iter()).as_deref(),
            Some("host:team/repo")
        );
        assert!(select_fetch_remote([rows[1], rows[1]].into_iter()).is_none());
        assert!(
            select_fetch_remote([rows[0], ("remote.fork.url", "other:team/repo")].into_iter())
                .is_none()
        );
    }
}
