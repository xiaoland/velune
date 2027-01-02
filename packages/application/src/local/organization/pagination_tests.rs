use super::*;
use crate::config::{ConversationBrowserGrouping, ConversationGroupSort};
use crate::{
    ApplicationService, ClientViewId, Command, ConversationOrganizationChange, Options, Response,
};
use std::time::Instant;
use velune_test_support::TempRoot;

mod observation;
use observation::observation_d02_lookup_fixture;
mod windows;
use windows::cold_fixture;
mod activity_facts;
mod groups;
mod groups_attention;
mod ordering;
mod origin;
mod pins;
mod search_links;
mod summary_pages;

struct Fixture(TempRoot);
impl Fixture {
    fn new(collapsed: bool) -> Self {
        let root = TempRoot::new("pagination");
        fs::write(
            root.join("huihua_sessions.mts"),
            r#"
import json, pathlib, sys, time
root = pathlib.Path(__file__).parent
request = json.load(sys.stdin)
if request['operation'] == 'index':
    with (root / 'scans').open('a') as log: log.write('index\n')
    time.sleep(0.15)
    if (root / 'fail').exists(): sys.exit(1)
else:
    with (root / 'reads').open('a') as log: log.write(json.dumps(request['nativeIds']) + '\n')
    if (root / 'reject-changed').exists() and '0-0' in request['nativeIds']: sys.exit(1)
rows = [
 {'nativeId':f'{group}-{row}','title':{'source':'native','text':f'Group {group} row {row}'},
  'cwd':f'/synthetic/project-{group}','updatedAtUnixMs':100000-group*100-row,'createdAtUnixMs':100000-group*100-row}
 for group in range(6) for row in range(4)]
if (root / 'bump').exists():
    rows[-1]['updatedAtUnixMs'] += 5000
if (root / 'new-created').exists():
    rows.append({'nativeId':'1-99','title':{'source':'native','text':'Newly created row'},
     'cwd':'/synthetic/project-1','updatedAtUnixMs':200000,'createdAtUnixMs':200000})
if (root / 'changed').exists():
    rows[0]['title']['text'] = 'renamed'
def revision(row):
    if (root / 'bump').exists() and row['nativeId'] == '5-3': return '3'
    return '2' if row['title']['text'] == 'renamed' else '1'
if request['operation'] == 'index':
    print(json.dumps({'contractVersion':1,'entries':[
        dict(nativeId=row['nativeId'], revision=revision(row), cwd=row['cwd'],
             createdAtUnixMs=row['createdAtUnixMs'], modifiedAtUnixMs=row['updatedAtUnixMs']) for row in rows]}))
else:
    page = [row for row in rows if row['nativeId'] in request['nativeIds']]
    print(json.dumps({'contractVersion':1,'sessions':page,
                      'observations':{r['nativeId']:dict(revision=revision(r)) for r in page}}))
"#,
        )
        .unwrap();
        let runtime = RuntimeInstance {
            enabled: true,
            id: "synthetic".into(),
            name: "Synthetic".into(),
            type_id: RuntimeKind::DeepSeek,
            gateway_id: "default".into(),
            settings: BTreeMap::from([
                ("binary".into(), "/synthetic/unused-agent".into()),
                ("nodeBinary".into(), "/usr/bin/python3".into()),
                (
                    "agentDir".into(),
                    root.join("state").to_string_lossy().into_owned(),
                ),
            ]),
        };
        let mut config = crate::repository::PersistedConfig {
            agent_harnesses: crate::runtime_catalog::migrate_runtime_instances(vec![runtime])
                .unwrap()
                .1,
            ..Default::default()
        };
        config.gateways.push(GatewayConfig {
            id: "default".into(),
            name: "Default".into(),
            providers: Vec::new(),
            routes: Vec::new(),
        });
        config.conversation_browser_group_limit = 2;
        config.conversation_browser_total_limit = 4;
        config.conversation_browser_preferences.grouping = ConversationBrowserGrouping::Project;
        config.conversation_browser_preferences.group_sort = ConversationGroupSort::Manual;
        config.conversation_browser_preferences.group_order = (0..6).map(Self::key).collect();
        if collapsed {
            config
                .conversation_browser_preferences
                .collapsed
                .extend([Self::key(3), Self::key(4)]);
        }
        fs::write(
            root.join("generic-config.json"),
            serde_json::to_vec(&config).unwrap(),
        )
        .unwrap();
        let mut library = velune_application_api::ProjectLibrary::default();
        for group in 0..6 {
            let mut project =
                crate::local::project_library::new_project(format!("Project {group}")).unwrap();
            project.id = format!("project-{group}");
            let path = format!("/synthetic/project-{group}");
            project
                .locations
                .push(velune_application_api::ProjectLocation::Directory {
                    site: velune_application_api::ProjectSite {
                        host_id: crate::local::project_library::UNBOUND_HOST.into(),
                        filesystem: velune_agent_runtime::execution::ExecutionTarget::Local
                            .target_identity_key(),
                    },
                    canonical_path: path.clone(),
                    path,
                });
            library.projects.push(project);
        }
        crate::local::project_library::write_test_library(root.path(), library);
        Self(root)
    }
    fn key(group: usize) -> ConversationGroupKey {
        ConversationGroupKey::Project {
            path: Some(format!("project-{group}")),
        }
    }
    fn open(&self) -> ApplicationService {
        ApplicationService::open(Options {
            home_directory: self.0.to_path_buf(),
            resources_directory: self.0.to_path_buf(),
        })
        .unwrap()
    }
    fn scan_count(&self) -> usize {
        fs::read_to_string(self.0.join("scans"))
            .unwrap()
            .lines()
            .count()
    }
    /// Reads until `ready`, waiting on the list change feed for the worker-read
    /// flags (failed turns) that arrive after the first page.
    fn settled<T>(
        service: &ApplicationService,
        view: &str,
        read: impl Fn() -> T,
        ready: impl Fn(&T) -> bool,
    ) -> T {
        let await_list = |list: Option<u64>| {
            let Response::AwaitChanges(notice) = service
                .execute(
                    ClientViewId(view.into()),
                    Command::AwaitChanges {
                        list,
                        composer: None,
                        conversations: Vec::new(),
                        topics: Vec::new(),
                        wait_ms: 10_000,
                    },
                )
                .unwrap()
            else {
                panic!("change response")
            };
            notice.list
        };
        let mut token = await_list(None);
        for _ in 0..20 {
            let value = read();
            if ready(&value) {
                return value;
            }
            token = await_list(Some(token));
        }
        panic!("the worker read never settled")
    }
    fn read(service: &ApplicationService, view: &str) -> crate::ConfigurationSnapshot {
        let Response::ReadConfiguration(value) = service
            .execute(ClientViewId(view.into()), Command::ReadConfiguration)
            .unwrap()
        else {
            panic!("configuration response")
        };
        value
    }
    fn more(
        service: &ApplicationService,
        view: &str,
        group: usize,
    ) -> crate::ConfigurationSnapshot {
        let Response::LoadMoreConversations(value) = service
            .execute(
                ClientViewId(view.into()),
                Command::LoadMoreConversations {
                    group: Self::key(group),
                },
            )
            .unwrap()
        else {
            panic!("pagination response")
        };
        value
    }
}

#[test]
fn finding_an_unknown_conversation_reads_only_the_runtime_it_names() {
    observation_d02_lookup_fixture(false, false);
}

#[test]
fn a_collapsed_group_counts_the_signals_of_rows_it_does_not_load() {
    use std::io::Write;

    let fixture = cold_fixture(4);
    let (repository, _) = crate::repository::Repository::open(&fixture.0).unwrap();
    repository
        .store_conversation_organization(&crate::config::ConversationOrganization::default())
        .unwrap();
    drop(repository);
    let failed = "00000000-0000-4000-8000-000004000003";
    let error = serde_json::json!({
        "type":"assistant", "uuid":"failure", "parentUuid":"u-4-3", "sessionId":failed,
        "cwd":"/synthetic/project-4", "timestamp":"2026-01-02T00:00:00Z", "isApiErrorMessage":true,
        "message":{"role":"assistant", "content":[{"type":"text","text":"Fixture error"}]}
    });
    writeln!(
        fs::OpenOptions::new()
            .append(true)
            .open(
                fixture
                    .0
                    .join(format!("state/projects/group-4/{failed}.jsonl"))
            )
            .unwrap(),
        "{error}"
    )
    .unwrap();
    let app = fixture.open();
    Fixture::read(&app, "view");
    Fixture::more(&app, "view", 4);
    let expanded = Fixture::settled(
        &app,
        "view",
        || Fixture::more(&app, "view", 4),
        |snapshot| snapshot.conversations.iter().any(|row| row.failed),
    );
    let group = |snapshot: &crate::ConfigurationSnapshot| {
        snapshot
            .conversation_groups
            .iter()
            .find(|group| group.key == Fixture::key(4))
            .cloned()
            .unwrap()
    };
    let rows: Vec<_> = expanded
        .conversations
        .iter()
        .filter(|row| row.group.as_ref() == Some(&Fixture::key(4)))
        .collect();
    let open = group(&expanded);
    assert_eq!((open.loaded, open.total), (4, 4));
    assert_eq!(rows.len(), 4);
    let unread = rows.iter().filter(|row| row.unread).count() as u32;
    assert!(rows.iter().any(|row| row.failed));
    assert_eq!(
        open.signals,
        Some(crate::ConversationGroupSignals {
            waiting: 0,
            running: 0,
            background_running: 0,
            failed: 1,
            unread,
        })
    );
    let mut preferences = expanded.conversation_browser_preferences;
    preferences.collapsed.push(Fixture::key(4));
    let Response::SetConversationBrowserPreferences(folded) = app
        .execute(
            ClientViewId("view".into()),
            Command::SetConversationBrowserPreferences { preferences },
        )
        .unwrap()
    else {
        panic!("preference response")
    };
    let folded = group(&folded);
    assert!(folded.collapsed);
    assert_eq!(folded.loaded, 0);
    assert_eq!(folded.signals, open.signals);
    app.close(false).unwrap();
}

#[test]
fn analytics_project_fallback_includes_unlisted_native_archives() {
    analytics_project_fallback_fixture(false);
}

#[test]
fn observation_d02_project_filter_reports_unknown_membership_when_history_fails() {
    analytics_project_fallback_fixture(true);
}

fn analytics_project_fallback_fixture(fail_archive: bool) {
    let root = TempRoot::new("analytics-project-archive");
    let codex = root.executable("codex", r#"#!/usr/bin/python3
import json, pathlib, sys
if "--version" in sys.argv:
    print("codex-cli 0.166.0")
    raise SystemExit(0)
for line in sys.stdin:
    request = json.loads(line)
    if "id" not in request: continue
    method = request["method"]
    if method == "initialize":
        result = {}
    elif method == "project/list":
        result = {"data": [{"id":"work","name":"Work","roots":[]}], "nextCursor":None}
    else:
        assert method == "thread/list", method
        archive = request["params"]["archived"]
        if archive and (pathlib.Path(__file__).parent / 'fail-archive').exists():
            print(json.dumps({'id':request['id'],'error':{'code':-32000,'message':'archive unavailable'}}), flush=True)
            continue
        result = {"data":[
            {"id":"archived-only","name":"Archived","cwd":"/synthetic/work","createdAt":1,"updatedAt":10,"historyMode":"paginated"},
            {"id":"deleted-project","name":"Deleted","createdAt":1,"updatedAt":9,"historyMode":"paginated"},
        ] if archive else [], "nextCursor":None}
    print(json.dumps({"id":request["id"],"result":result}), flush=True)
"#);
    let runtime = RuntimeInstance {
        enabled: true,
        id: "codex".into(),
        name: "Codex".into(),
        type_id: RuntimeKind::Codex166,
        gateway_id: "default".into(),
        settings: BTreeMap::from([
            ("binary".into(), codex.display().to_string()),
            (
                "agentDir".into(),
                root.dir("codex-home").display().to_string(),
            ),
        ]),
    };
    let config = crate::repository::PersistedConfig {
        agent_harnesses: crate::runtime_catalog::migrate_runtime_instances(vec![runtime])
            .unwrap()
            .1,
        gateways: vec![GatewayConfig {
            id: "default".into(),
            name: "Default".into(),
            providers: vec![],
            routes: vec![],
        }],
        ..Default::default()
    };
    root.write("generic-config.json", serde_json::to_vec(&config).unwrap());
    let mut work = crate::local::project_library::new_project("Work".into()).unwrap();
    work.id = "work".into();
    work.locations
        .push(velune_application_api::ProjectLocation::Directory {
            site: velune_application_api::ProjectSite {
                host_id: crate::local::project_library::UNBOUND_HOST.into(),
                filesystem: velune_agent_runtime::execution::ExecutionTarget::Local
                    .target_identity_key(),
            },
            path: "/synthetic/work".into(),
            canonical_path: "/synthetic/work".into(),
        });
    crate::local::project_library::write_test_library(
        root.path(),
        velune_application_api::ProjectLibrary {
            projects: vec![work],
            ..Default::default()
        },
    );
    let app = crate::Application::open(Options {
        home_directory: root.to_path_buf(),
        resources_directory: root.to_path_buf(),
    })
    .unwrap();
    assert!(!app.runtime.shows_archived());
    let wanted = BTreeSet::from([
        "codex:archived-only",
        "codex:deleted-project",
        "codex:absent",
    ]);
    let index = app.runtime.analytics_project_index(&wanted);
    let projects = index.assignments;
    let project = projects
        .get("codex:archived-only")
        .expect("archived assignment");
    assert!(project.starts_with("project:"));
    assert!(!project.contains('/'));
    assert_eq!(index.labels[project], "Work");
    assert!(!projects.contains_key("codex:deleted-project"));
    assert!(!projects.contains_key("codex:absent"));
    let db = rusqlite::Connection::open(root.join("analytics.sqlite")).unwrap();
    db.execute_batch(
        "INSERT INTO request_usage (
             request_id,provider_id,provider_name,model_record_key,provider_model_id,
             protocol,started_at_ms,terminal_at_ms,elapsed_ms,outcome,
             usage_reported,usage_complete,input_tokens,output_tokens,conversation_id
         ) VALUES
             ('legacy-archived','p','Provider','m','Model','responses',1,2,1,'completed',1,1,200,20,'codex:archived-only'),
             ('legacy-deleted','p','Provider','m','Model','responses',1,2,1,'completed',1,1,200,20,'codex:deleted-project');",
    ).unwrap();
    let scope = velune_application_api::ObservedScope {
        from_ms: 0,
        to_ms: 10,
        day_boundaries_ms: vec![0, 10],
        project_id: None,
        runtime_id: None,
        provider_id: None,
        model_key: None,
    };
    let velune_application_api::ObservedAnalyticsResult::Usage(report) = app
        .read_observed_analytics(velune_application_api::ObservedAnalyticsQuery::Usage {
            scope: scope.clone(),
            source: velune_application_api::ObservedSource::Gateway,
            grouping: velune_application_api::UsageGrouping::Project,
        })
        .unwrap()
    else {
        panic!("expected usage report")
    };
    assert_eq!(
        report
            .ranking
            .iter()
            .find(|row| &row.key == project)
            .unwrap()
            .totals
            .current_project_count,
        1
    );
    assert_eq!(
        report
            .ranking
            .iter()
            .find(|row| row.key.is_empty())
            .unwrap()
            .label,
        "项目未知"
    );
    assert!(!app.runtime.shows_archived());
    if fail_archive {
        root.write("fail-archive", "");
        let result =
            app.read_observed_analytics(velune_application_api::ObservedAnalyticsQuery::Usage {
                scope: velune_application_api::ObservedScope {
                    project_id: Some(project.clone()),
                    ..scope.clone()
                },
                source: velune_application_api::ObservedSource::Gateway,
                grouping: velune_application_api::UsageGrouping::Project,
            });
        let Err(error) = result else {
            panic!("an incomplete membership check returned a total");
        };
        let failure = crate::Failure::from(error);
        assert_eq!(failure.class(), crate::FailureClass::Unavailable);
        assert_eq!(failure.phase, "history_archive");
        let unfiltered =
            app.read_observed_analytics(velune_application_api::ObservedAnalyticsQuery::Usage {
                scope,
                source: velune_application_api::ObservedSource::Gateway,
                grouping: velune_application_api::UsageGrouping::Project,
            });
        assert!(
            unfiltered.is_ok(),
            "missing project membership obstructed unfiltered usage"
        );
    }
}
