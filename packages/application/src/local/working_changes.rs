use super::agent_files::NativeAgentFiles;
use super::*;
use crate::{
    ChangeKind, ChangedFile, DiffContextRange, DiffLine, DiffLineKind, FileDiff, Response,
    WorkingChanges,
};
use velune_agent_runtime::probe::ProbeBudget;

const DIFF_LIMIT: usize = 1024 * 1024;

impl CoreRuntime {
    pub(crate) fn working_directory(
        &self,
        runtime_id: &str,
        id: &str,
    ) -> Result<(NativeAgentFiles, PathBuf), RuntimeError> {
        self.resolve_working_directory(runtime_id, id, false)
    }

    pub(super) fn resolve_working_directory(
        &self,
        runtime_id: &str,
        id: &str,
        record: bool,
    ) -> Result<(NativeAgentFiles, PathBuf), RuntimeError> {
        let address = self.conversation_operation_runtime_id(runtime_id, id)?;
        let runtime_id = address.as_str();
        let runtime = self
            .resolve_runtime_address(runtime_id)
            .require_configured()?
            .instance();
        let (runtime_id, id, cwd) =
            if let Some(segment) = self.link_of(id).and_then(|link| link.segments.last()) {
                (
                    segment.runtime_instance_id.as_str(),
                    segment.native_conversation_id.as_str(),
                    segment.cwd.clone(),
                )
            } else {
                let cwd = std::iter::once(&self.session)
                    .chain(&self.parked)
                    .find(|session| session.presents(id))
                    .and_then(|session| session.projected()?.conversation.cwd.clone())
                    .or_else(|| self.listed_summary(runtime, id)?.cwd.clone());
                (runtime_id, id, cwd)
            };
        if record && cwd.is_some() {
            self.record_workspace_file_origin(runtime_id, id)?;
        }
        let files = self.original_agent_files(runtime_id, id)?;
        let files = files.native()?.clone();
        let cwd = cwd.ok_or_else(|| RuntimeError::invalid("此会话没有工作目录"))?;
        let path = files.path(&cwd, None)?;
        Ok((files, path))
    }
}

#[derive(Clone)]
pub(crate) struct GitRead {
    pub(super) files: NativeAgentFiles,
    pub(super) key: GitReadKey,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct GitReadKey {
    pub(super) machine: String,
    pub(super) directory: PathBuf,
    pub(super) kind: GitReadKind,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum GitReadKind {
    Branch,
    Changes,
    Diff(String, Option<DiffContextRange>),
}

impl GitReadKey {
    pub(crate) fn unavailable(&self) -> Response {
        match &self.kind {
            GitReadKind::Branch => Response::ReadWorkingBranch(None),
            GitReadKind::Changes => Response::ReadWorkingChanges(WorkingChanges {
                directory: self.directory.to_string_lossy().into_owned(),
                repository: None,
                branch: None,
                files: Vec::new(),
                unavailable: true,
            }),
            GitReadKind::Diff(path, _) => Response::ReadFileDiff(FileDiff {
                base_revision: None,
                path: path.clone(),
                lines: Vec::new(),
                truncated: false,
                unavailable: true,
            }),
        }
    }
}

impl GitRead {
    fn git(
        &self,
        directory: &Path,
        args: &[&str],
        budget: &ProbeBudget,
    ) -> Result<velune_agent_runtime::execution::RuntimeCommandOutput, RuntimeError> {
        self.files.git(directory, args, budget, 16 * DIFF_LIMIT)
    }

    fn git_text(
        &self,
        directory: &Path,
        args: &[&str],
        budget: &ProbeBudget,
    ) -> Result<String, RuntimeError> {
        let output = self.git(directory, args, budget)?;
        if output.exit_code != 0 || output.truncated {
            return Err(RuntimeError::invalid_message(format!(
                "git {} 失败或结果超过上限：{}",
                args.first().unwrap_or(&""),
                output.stderr.trim(),
            )));
        }
        Ok(output.stdout)
    }

    pub(crate) fn run(&self, budget: &ProbeBudget) -> Result<Response, RuntimeError> {
        let result = match &self.key.kind {
            GitReadKind::Branch => Ok(Response::ReadWorkingBranch(self.branch(budget))),
            GitReadKind::Changes => self
                .working_changes(budget)
                .map(Response::ReadWorkingChanges),
            GitReadKind::Diff(path, context) => self
                .file_diff(path, context.as_ref(), budget)
                .map(Response::ReadFileDiff),
        };
        if budget.finished() {
            return Ok(self.key.unavailable());
        }
        result
    }

    fn branch(&self, budget: &ProbeBudget) -> Option<String> {
        let output = self
            .git(
                &self.key.directory,
                &["symbolic-ref", "--short", "-q", "HEAD"],
                budget,
            )
            .ok()?;
        output
            .exit_code
            .eq(&0)
            .then(|| output.stdout.trim().to_owned())
            .filter(|branch| !branch.is_empty())
    }

    fn working_changes(&self, budget: &ProbeBudget) -> Result<WorkingChanges, RuntimeError> {
        let probe = self.git(
            &self.key.directory,
            &["rev-parse", "--show-toplevel"],
            budget,
        )?;
        if probe.exit_code != 0 {
            let reason = probe.stderr;
            if !reason.contains("not a git repository") {
                return Err(RuntimeError::invalid_message(reason.trim().to_owned()));
            }
            return Ok(WorkingChanges {
                directory: self.key.directory.to_string_lossy().into_owned(),
                repository: None,
                branch: None,
                files: Vec::new(),
                unavailable: false,
            });
        }
        let root = PathBuf::from(probe.stdout.trim());
        let status = self.git_text(
            &root,
            &[
                "status",
                "--porcelain=v2",
                "--branch",
                "-z",
                "--untracked-files=all",
            ],
            budget,
        )?;
        let (branch, mut files) = parse_status(&status);
        if let Ok(numstat) = self.git_text(
            &root,
            &[
                "diff",
                "HEAD",
                "--numstat",
                "-z",
                "--find-renames",
                "--no-textconv",
            ],
            budget,
        ) {
            let counts = parse_numstat(&numstat);
            for file in &mut files {
                if let Some(stat) = counts.get(&file.path) {
                    file.additions = stat.additions;
                    file.deletions = stat.deletions;
                    file.binary = stat.binary;
                }
            }
        }
        Ok(WorkingChanges {
            directory: self.key.directory.to_string_lossy().into_owned(),
            repository: Some(root.to_string_lossy().into_owned()),
            branch,
            files,
            unavailable: false,
        })
    }

    fn file_diff(
        &self,
        path: &str,
        context: Option<&DiffContextRange>,
        budget: &ProbeBudget,
    ) -> Result<FileDiff, RuntimeError> {
        let relative = Path::new(path);
        if path.is_empty()
            || relative.is_absolute()
            || relative
                .components()
                .any(|part| matches!(part, std::path::Component::ParentDir))
        {
            return Err(RuntimeError::invalid("指定的文件路径无效"));
        }
        let root = PathBuf::from(
            self.git_text(
                &self.key.directory,
                &["rev-parse", "--show-toplevel"],
                budget,
            )?
            .trim(),
        );
        let head = self.git(&root, &["rev-parse", "--verify", "--quiet", "HEAD"], budget)?;
        let base_revision = head.exit_code.eq(&0).then(|| head.stdout.trim().to_owned());
        let tracked_in_head = if let Some(base) = &base_revision {
            self.git(
                &root,
                &["cat-file", "-e", &format!("{base}:{path}")],
                budget,
            )?
            .exit_code
            .eq(&0)
        } else {
            false
        };
        let tracked = tracked_in_head
            || self
                .git(
                    &root,
                    &[
                        "--literal-pathspecs",
                        "ls-files",
                        "--error-unmatch",
                        "--",
                        path,
                    ],
                    budget,
                )?
                .exit_code
                .eq(&0);
        let output = if tracked {
            let base = base_revision.as_deref().unwrap_or("--cached");
            self.git(
                &root,
                &[
                    "--literal-pathspecs",
                    "diff",
                    base,
                    "--no-ext-diff",
                    "--no-textconv",
                    "--no-renames",
                    "--",
                    path,
                ],
                budget,
            )?
        } else {
            self.git(
                &root,
                &[
                    "diff",
                    "--no-index",
                    "--no-ext-diff",
                    "--",
                    "/dev/null",
                    path,
                ],
                budget,
            )?
        };
        if !(0..=1).contains(&output.exit_code) {
            return Err(RuntimeError::invalid_message(format!(
                "git diff 失败：{}",
                output.stderr.trim()
            )));
        }
        let truncated = output.truncated || output.stdout.len() > DIFF_LIMIT;
        let text = &output.stdout[..output.stdout.floor_char_boundary(DIFF_LIMIT)];
        let lines = parse_diff(text);
        if let Some(range) = context {
            if !contains_context_range(&lines, range) {
                return Err(RuntimeError::invalid(
                    "差异上下文已变化，请重新打开文件差异",
                ));
            }
            return self.read_diff_context(&root, path, range, base_revision.as_deref(), budget);
        }
        Ok(FileDiff {
            path: path.into(),
            lines,
            base_revision,
            truncated,
            unavailable: false,
        })
    }

    fn read_diff_context(
        &self,
        root: &Path,
        path: &str,
        range: &DiffContextRange,
        head: Option<&str>,
        budget: &ProbeBudget,
    ) -> Result<FileDiff, RuntimeError> {
        let Some(head) = head.filter(|head| *head == range.base_revision) else {
            return Err(RuntimeError::invalid(
                "工作区基线已变化，请重新打开文件差异",
            ));
        };
        if range.old_start == 0 || !(1..=256).contains(&range.count) {
            return Err(RuntimeError::invalid("差异上下文范围无效"));
        }
        let object = format!("{head}:{path}");
        let size = self.git_text(root, &["cat-file", "-s", &object], budget)?;
        if size
            .trim()
            .parse::<usize>()
            .ok()
            .is_none_or(|n| n > 16 * DIFF_LIMIT)
        {
            return Err(RuntimeError::invalid("此文件过大，无法读取折叠的上下文"));
        }
        let blob = self.git_text(root, &["cat-file", "blob", &object], budget)?;
        let mut bytes = 0;
        let mut lines = Vec::new();
        for text in blob
            .lines()
            .skip((range.old_start - 1) as usize)
            .take(range.count as usize)
        {
            bytes += text.len();
            if bytes > DIFF_LIMIT {
                break;
            }
            lines.push(DiffLine {
                kind: DiffLineKind::Context,
                text: text.into(),
            });
        }
        if lines.is_empty() || lines.len() < range.count as usize && bytes <= DIFF_LIMIT {
            return Err(RuntimeError::invalid("差异上下文范围超出文件"));
        }
        Ok(FileDiff {
            path: path.into(),
            truncated: lines.len() < range.count as usize,
            lines,
            base_revision: Some(head.into()),
            unavailable: false,
        })
    }
}

fn contains_context_range(lines: &[DiffLine], range: &DiffContextRange) -> bool {
    let Some(end) = range.old_start.checked_add(range.count) else {
        return false;
    };
    let mut after_previous = None;
    for line in lines.iter().filter(|line| line.kind == DiffLineKind::Hunk) {
        let Some(old_range) = line.text.split_ascii_whitespace().nth(1) else {
            return false;
        };
        let (start, count) = old_range.split_once(',').unwrap_or((old_range, "1"));
        let (Ok(start), Ok(count)) = (
            start.trim_start_matches('-').parse::<u32>(),
            count.parse::<u32>(),
        ) else {
            return false;
        };
        if after_previous.is_some_and(|after| range.old_start >= after && end <= start) {
            return true;
        }
        after_previous = start.checked_add(count);
    }
    false
}

fn parse_status(output: &str) -> (Option<String>, Vec<ChangedFile>) {
    let mut branch = None;
    let mut files = Vec::new();
    let mut records = output.split('\0');
    while let Some(record) = records.next() {
        let file = |kind, path: &str| ChangedFile {
            path: path.into(),
            kind,
            staged: false,
            unstaged: false,
            additions: None,
            deletions: None,
            binary: false,
        };
        let mut fields = record.splitn(2, ' ');
        match (fields.next(), fields.next()) {
            (Some("#"), Some(header)) => {
                if let Some(name) = header.strip_prefix("branch.head ") {
                    branch = (name != "(detached)").then(|| name.to_owned());
                }
            }
            (Some(kind @ ("1" | "2")), Some(rest)) => {
                let fields: Vec<&str> = rest.splitn(if kind == "1" { 8 } else { 9 }, ' ').collect();
                let Some(path) = fields.last() else { continue };
                let &[index, worktree] = fields[0].as_bytes() else {
                    continue;
                };
                let change = if kind == "2" {
                    ChangeKind::Renamed {
                        from: records.next().unwrap_or_default().into(),
                    }
                } else {
                    match (index, worktree) {
                        (b'A', _) => ChangeKind::Added,
                        (b'D', _) | (_, b'D') => ChangeKind::Deleted,
                        _ => ChangeKind::Modified,
                    }
                };
                let mut changed = file(change, path);
                changed.staged = index != b'.';
                changed.unstaged = worktree != b'.';
                files.push(changed);
            }
            (Some("u"), Some(rest)) => {
                if let Some(path) = rest.splitn(10, ' ').nth(9) {
                    let mut changed = file(ChangeKind::Conflicted, path);
                    changed.unstaged = true;
                    files.push(changed);
                }
            }
            (Some("?"), Some(path)) => {
                let mut changed = file(ChangeKind::Untracked, path);
                changed.unstaged = true;
                files.push(changed);
            }
            _ => {}
        }
    }
    (branch, files)
}

struct FileStat {
    additions: Option<u32>,
    deletions: Option<u32>,
    binary: bool,
}

fn parse_numstat(output: &str) -> BTreeMap<String, FileStat> {
    let mut records = output.split_terminator('\0');
    let mut counts = BTreeMap::new();
    while let Some(record) = records.next() {
        let mut fields = record.splitn(3, '\t');
        let (Some(additions), Some(deletions), Some(path)) =
            (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        let path = if path.is_empty() {
            let Some((_, destination)) = records.next().zip(records.next()) else {
                break;
            };
            destination
        } else {
            path
        };
        counts.insert(
            path.to_owned(),
            FileStat {
                additions: additions.parse().ok(),
                deletions: deletions.parse().ok(),
                binary: additions == "-" && deletions == "-",
            },
        );
    }
    counts
}

#[cfg(test)]
#[test]
fn numstat_distinguishes_rename_destination_and_binary_counts() {
    let stats =
        parse_numstat("0\t0\t\0docs/old.md\0docs/new.md\0-\t-\tasset.png\x0012\t0\tnew.txt\0");
    assert_eq!(stats["docs/new.md"].additions, Some(0));
    assert_eq!(stats["docs/new.md"].deletions, Some(0));
    assert!(!stats.contains_key("docs/old.md"));
    assert!(stats["asset.png"].binary);
    assert_eq!(stats["asset.png"].deletions, None);
    assert_eq!(stats["new.txt"].additions, Some(12));
}

fn parse_diff(text: &str) -> Vec<DiffLine> {
    let mut in_hunk = false;
    text.lines()
        .filter_map(|line| {
            let (kind, text) = if line.starts_with("@@") {
                in_hunk = true;
                (DiffLineKind::Hunk, line)
            } else if !in_hunk {
                if line.starts_with("Binary files")
                    || line.starts_with("old mode")
                    || line.starts_with("new mode")
                {
                    (DiffLineKind::Notice, line)
                } else {
                    return None;
                }
            } else if let Some(rest) = line.strip_prefix('+') {
                (DiffLineKind::Added, rest)
            } else if let Some(rest) = line.strip_prefix('-') {
                (DiffLineKind::Removed, rest)
            } else if let Some(rest) = line.strip_prefix(' ') {
                (DiffLineKind::Context, rest)
            } else if line.starts_with('\\') {
                (DiffLineKind::Notice, line)
            } else if line.starts_with("diff ") {
                in_hunk = false;
                return None;
            } else {
                (DiffLineKind::Context, line)
            };
            Some(DiffLine {
                kind,
                text: text.into(),
            })
        })
        .collect()
}
