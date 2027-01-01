use super::*;

const ACTIVE_INTERVAL_MS: i64 = 30 * 24 * 60 * 60 * 1000;
const MIN_SESSIONS: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ProjectSuggestionLocation {
    pub site: ProjectSite,
    pub path: String,
    pub session_count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ProjectSuggestion {
    pub clue: ProjectClue,
    pub name: String,
    pub session_count: u32,
    pub latest_activity_unix_ms: i64,
    pub locations: Vec<ProjectSuggestionLocation>,
}

pub struct ProjectSuggestionObservation<'a> {
    pub session: &'a ProjectSessionAddress,
    pub facts: &'a ObservedProjectLocation,
    pub latest_activity_unix_ms: Option<i64>,
    pub assigned: bool,
    pub child: bool,
    pub archived: bool,
}

#[derive(Default)]
struct Candidate<'a> {
    sessions: BTreeSet<&'a ProjectSessionAddress>,
    latest: i64,
    locations: BTreeMap<(&'a ProjectSite, &'a str), u32>,
}

pub fn project_suggestions<'a>(
    now_unix_ms: i64,
    observations: impl IntoIterator<Item = ProjectSuggestionObservation<'a>>,
) -> Vec<ProjectSuggestion> {
    let mut candidates = BTreeMap::<&ProjectClue, Candidate<'a>>::new();
    for item in observations {
        if item.assigned || item.child || item.archived {
            continue;
        }
        let Some(activity) = item.latest_activity_unix_ms.filter(|activity| {
            (now_unix_ms.saturating_sub(ACTIVE_INTERVAL_MS)..=now_unix_ms).contains(activity)
        }) else {
            continue;
        };
        let ProjectLocation::Directory { site, .. } = &item.facts.location else {
            continue;
        };
        let Some(root) = item.facts.checkout_root.as_deref() else {
            continue;
        };
        let Some(clue) = item
            .facts
            .clues
            .iter()
            .find(|clue| clue.site.is_none())
            .or_else(|| item.facts.clues.first())
        else {
            continue;
        };
        let candidate = candidates.entry(clue).or_default();
        candidate.latest = candidate.latest.max(activity);
        if candidate.sessions.insert(item.session) {
            let count = candidate.locations.entry((site, root)).or_default();
            *count = count.saturating_add(1);
        }
    }
    let mut results = Vec::new();
    for (clue, candidate) in candidates {
        if candidate.sessions.len() < MIN_SESSIONS {
            continue;
        }
        let mut locations = candidate
            .locations
            .into_iter()
            .map(|((site, path), session_count)| ProjectSuggestionLocation {
                site: site.clone(),
                path: path.to_owned(),
                session_count,
            })
            .collect::<Vec<_>>();
        locations.sort_unstable_by(|a, b| {
            b.session_count
                .cmp(&a.session_count)
                .then_with(|| (&a.site, &a.path).cmp(&(&b.site, &b.path)))
        });
        let name = if clue.site.is_none() {
            &clue.key
        } else {
            &locations[0].path
        }
        .rsplit('/')
        .find(|part| !part.is_empty())
        .unwrap_or(&clue.key);
        results.push(ProjectSuggestion {
            clue: clue.clone(),
            name: name.to_owned(),
            session_count: locations
                .iter()
                .fold(0u32, |sum, item| sum.saturating_add(item.session_count)),
            latest_activity_unix_ms: candidate.latest,
            locations,
        });
    }
    results.sort_unstable_by(|a, b| {
        (b.session_count, b.latest_activity_unix_ms)
            .cmp(&(a.session_count, a.latest_activity_unix_ms))
            .then_with(|| a.clue.cmp(&b.clue))
    });
    results
}
