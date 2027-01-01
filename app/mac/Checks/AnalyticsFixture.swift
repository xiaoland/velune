#if VELUNE_DEV_CHECKS
import Foundation
import VeluneBindings

enum AnalyticsFixture {
    static let now: Int64 = 1_700_000_100_000
    static let v1 = """
    PRAGMA journal_mode=WAL;
    PRAGMA wal_autocheckpoint=0;
    CREATE TABLE request_usage (
        request_id TEXT PRIMARY KEY, provider_id TEXT NOT NULL, provider_name TEXT NOT NULL,
        model_record_key TEXT NOT NULL, provider_model_id TEXT NOT NULL, protocol TEXT NOT NULL,
        started_at_ms INTEGER NOT NULL, terminal_at_ms INTEGER NOT NULL, elapsed_ms INTEGER NOT NULL,
        first_output_ms INTEGER, terminal_elapsed_ms INTEGER, status INTEGER, outcome TEXT NOT NULL,
        input_tokens INTEGER, output_tokens INTEGER, reasoning_output_tokens INTEGER, cached_input_tokens INTEGER,
        cache_read_input_tokens INTEGER, cache_creation_input_tokens INTEGER, usage_reported INTEGER NOT NULL,
        usage_complete INTEGER NOT NULL, uncached_input_tokens INTEGER
    );
    INSERT INTO request_usage VALUES (
        'legacy-req-1/2', 'prov-1', 'Test Provider', 'model-1', 'gpt-5.5', 'responses',
        1700000000000, 1700000004000, 4000, 500, 3500, 200, 'completed',
        1000, 300, 50, NULL, 400, NULL, 1, 1, 600
    );
    PRAGMA user_version=1;
    """
    static let v4 = """
    INSERT INTO request_usage VALUES (
    'turn-req-1', 'prov-1', 'Test Provider', 'model-1', 'gpt-5.5', 'responses',
    1700000011000, 1700000014000, 3000, 400, 2600, 200, 'completed',
    1200, 250, 20, NULL, 300, NULL, 1, 1, 900,
    'turn-req-1', 1, 'rt-codex', 'Codex Workspace', 'codex', 'conv-1', 'e2e-turn-1', 'local', NULL, 'project:fixture', 850, 'USD', 'fixture-v1', 120, 340, 560, 780, 0, NULL
    );
    INSERT INTO turn_execution VALUES (
    'e2e-turn-1', 'act-1', 'exec-1', 'conv-1', 'rt-codex', 'Codex Workspace', 'codex',
    'local', 'userTurn', 'managed', 'model-1', 'gpt-5.5', NULL, 'workspace-write',
    1700000010000, 1700000018000, 8000, 1000, 2000, '[[1700000014500,1700000015500]]',
    '[[1700000015500,1700000017500]]', 'completed', 1, 0, 0, 0, 0, 0, 0,
    1200, 250, 300, NULL, 20, 25000, 100000, NULL, NULL, 'project:fixture'
    );
    INSERT INTO turn_execution VALUES (
    'e2e-turn-2', 'act-2', 'exec-2', 'conv-2', 'rt-claude', 'Synthetic Claude', 'claude',
    'local', 'userTurn', 'native', NULL, 'claude-sonnet', NULL, 'default',
    1700000020000, 1700000030000, 10000, 0, NULL, '[]', '[]', 'completed',
    0, 0, 1, 0, 0, 0, 0, 60000, 1200, 45000, NULL, NULL, 60000, 100000, NULL, NULL, 'project:fixture'
    );
    INSERT INTO turn_activity VALUES
    ('e2e-turn-1', 0, 'turn', '用户轮次开始', 'started', 1700000010000, NULL, NULL, NULL, NULL),
    ('e2e-turn-1', 1, 'tool', 'Read', 'completed', 1700000015500, 1700000017500, 2000, 'tool-1', 12),
    ('e2e-turn-1', 2, 'turn', '轮次完成', 'completed', 1700000018000, 1700000018000, 0, NULL, NULL),
    ('e2e-turn-2', 0, 'compaction', '/Users/synthetic/private', 'completed', 1700000025000, NULL, NULL, NULL, NULL);
    INSERT INTO request_usage (
    request_id, provider_id, provider_name, model_record_key, provider_model_id, protocol,
    started_at_ms, terminal_at_ms, elapsed_ms, status, outcome, usage_reported, usage_complete,
    root_request_id, attempt_index, turn_id, conversation_id, runtime_id, timed_out
    ) VALUES
    ('retry-1','prov-1','Test Provider','model-1','gpt-5.5','responses',1700000010100,1700000011000,900,429,'failed',0,0,'retry-1',1,'e2e-turn-1','conv-1','rt-codex',0),
    ('retry-1/2','prov-2','Second Route','model-2','gpt-5.5','responses',1700000011000,1700000014000,3000,200,'completed',0,0,'retry-1',2,'e2e-turn-1','conv-1','rt-codex',0),
    ('timeout','prov-1','Test Provider','model-1','gpt-5.5','responses',1700000005000,1700000012000,7000,NULL,'failed',0,0,'timeout',1,NULL,NULL,NULL,1);
    INSERT INTO request_usage (
        request_id, provider_id, provider_name, model_record_key, provider_model_id, protocol,
        started_at_ms, terminal_at_ms, elapsed_ms, status, outcome, usage_reported, usage_complete,
        root_request_id, attempt_index, turn_id, conversation_id, runtime_id, input_tokens, output_tokens,
        cache_read_input_tokens, system_tool_bytes, current_input_bytes, history_bytes, tool_result_bytes
    ) VALUES
        ('peak-input','prov-1','Test Provider','model-1','gpt-5.5','responses',
        1700000014100,1700000014600,500,200,'completed',1,1,
        'peak-input',1,'e2e-turn-1','conv-1','rt-codex',36000,150,33000,120,340,2560,1280),
        ('latest-input','prov-1','Test Provider','model-1','gpt-5.5','responses',
        1700000014800,1700000015100,300,200,'completed',1,1,
        'latest-input',1,'e2e-turn-1','conv-1','rt-codex',26000,100,25000,120,240,1560,780);
    UPDATE request_usage SET prompt_json = '{
      "window":100000,"held":false,"side":false,
      "pieces":{"System":{"count":1,"tokens":100,"largest":100},
                "Tool":{"count":1,"tokens":150,"largest":150},
                "User":{"count":1,"tokens":950,"largest":950}}
    }' WHERE request_id='turn-req-1';
    UPDATE request_usage SET prompt_json = '{
      "window":100000,"held":false,"side":false,
      "pieces":{"System":{"count":1,"tokens":1000,"largest":1000},
                "Mcp":{"count":3,"tokens":1000,"largest":400},
                "Skill":{"count":2,"tokens":500,"largest":300},
                "Instruction":{"count":1,"tokens":1000,"largest":1000},
                "File":{"count":2,"tokens":8200,"largest":6000},
                "Result":{"count":4,"tokens":6500,"largest":3500},
                "User":{"count":3,"tokens":800,"largest":500},
                "Assistant":{"count":3,"tokens":' || (input_tokens-19000) || ',"largest":6000}}
    }' WHERE request_id IN ('peak-input','latest-input');
    WITH RECURSIVE counter(i) AS (
    SELECT 1 UNION ALL SELECT i+1 FROM counter WHERE i<205
    )
    INSERT INTO turn_execution (
    turn_id,activity_id,execution_id,conversation_id,runtime_id,runtime_name,runtime_kind,
    execution_location,execution_kind,model_source,model_label,started_at_ms,ended_at_ms,wall_duration_ms,
    human_wait_ms,human_wait_intervals_json,tool_intervals_json,outcome,tool_call_count,tool_failed_count,
    compaction_count,runtime_failure_count,runtime_retry_count,sub_agent_count,background_task_count,
    harness_input_tokens,harness_output_tokens,harness_context_tokens,harness_context_window,project_id
    ) SELECT 'later-'||i,'act-'||i,'exec-'||i,'conv-1','rt-codex','Codex Workspace','codex',
    'local','userTurn','managed', CASE WHEN i>100 THEN 'gpt-5.5-fast' ELSE 'gpt-5.5' END,
    1700000031000+i*100,1700000031050+i*100,50,0,'[]','[]','completed',0,0,
    CASE WHEN i=120 THEN 1 ELSE 0 END,0,0,0,0,1000,250,
    CASE WHEN i=205 THEN 84000 WHEN i BETWEEN 100 AND 119 THEN NULL WHEN i>120 THEN 28000 ELSE 4000+i*320 END,
    100000,'project:fixture' FROM counter;
    """

    static func official(now: Int64) -> ProviderAnalyticsReport {
        let start = ProviderReportProjection.monthStart(AnalyticsFormat.date(now))
        let end = now
        let profile = ProviderAccountProfile(lifetimeTokens: 1_524_000, peakDailyTokens: 450_000, longestTaskSeconds: 3600,
            currentStreakDays: 3, longestStreakDays: 9, fastModePercent: nil, reasoningEffort: nil, reasoningEffortPercent: nil,
            skillsExplored: nil, totalSkillsUsed: nil, totalThreads: 20,
            daily: [ProviderAccountDailyUsage(date: "2023-11-13", tokens: 0), ProviderAccountDailyUsage(date: "2023-11-14", tokens: 32_001)],
            topInvocations: [], statsAsOf: "2023-11-14", generatedAt: "2023-11-14T05:00:00Z")
        let credits = ProviderAccountCredits(hasCredits: true, unlimited: false, balance: "12.7500")
        let resets = ProviderAccountResets(availableCount: 2, grants: [ProviderAccountResetGrant(id: "synthetic-reset", resetType: "weekly", status: "available", grantedAt: "2023-11-01T00:00:00Z", expiresAt: "2023-12-01T00:00:00Z", title: "合成周限额重置权益", description: "仅为离屏验收提供的合成数据。")])
        let sourceModel = ProviderAnalyticsModelUsage(model: "gpt-6.1-sol", date: "2023-11-14",
            fromMs: nil, toMs: nil, inputTokens: nil, uncachedInputTokens: nil, cachedInputTokens: nil, outputTokens: nil,
            requests: nil, turns: 2, credits: 0, relativeUsage: nil)
        let apiModel = ProviderAnalyticsModelUsage(model: "gpt-5.5", date: "2023-11-14",
            fromMs: now - 86_400_000, toMs: now - 3_600_000, inputTokens: 100, uncachedInputTokens: 80,
            cachedInputTokens: 20, outputTokens: 30, requests: 2, turns: nil, credits: nil, relativeUsage: nil)
        let subscription = ProviderAnalyticsSource(id: "subscription", gatewayIds: ["default"], providerIds: ["chatgpt-1", "chatgpt-duplicate"], providerNames: ["ChatGPT 个人订阅", "同一账户的另一配置"], kind: .chatgptSubscription, identityKey: "synthetic-account", profileIdentityKey: "synthetic-profile", organizationId: nil, label: "ChatGPT 订阅账户", state: .available, scope: .subscriptionAccount, scopeId: nil, rangeStartAtMs: nil, rangeEndAtMs: nil, observedAtMs: now, dataRefreshedAtMs: nil, creditsObservedAtMs: now, resetCountObservedAtMs: now, resetGrantsObservedAtMs: now, profileObservedAtMs: now, modelUsageObservedAtMs: now, stale: false, refreshing: false, staleAreas: [], usage: nil, modelUsage: [sourceModel], costs: nil, profile: profile, credits: credits, bankedResets: resets, failures: [])
        let organization = ProviderAnalyticsSource(id: "organization", gatewayIds: ["default"], providerIds: ["api-root"], providerNames: ["生产 API（合成组织）"], kind: .openAiOrganization, identityKey: "synthetic-org", profileIdentityKey: nil, organizationId: "report-demo", label: "OpenAI Platform 组织 report-demo", state: .partialFailure, scope: .organization, scopeId: "report-demo", rangeStartAtMs: start, rangeEndAtMs: end, observedAtMs: now, dataRefreshedAtMs: nil, creditsObservedAtMs: nil, resetCountObservedAtMs: nil, resetGrantsObservedAtMs: nil, profileObservedAtMs: nil, modelUsageObservedAtMs: nil, stale: true, refreshing: false, staleAreas: [.organizationUsage], usage: ProviderAnalyticsUsage(inputTokens: 5_000_000, outputTokens: 840_000, requests: 2048, cachedInputTokens: 200_000, cacheCreationInputTokens: nil), modelUsage: [apiModel], costs: nil, profile: nil, credits: nil, bankedResets: nil, failures: [ProviderAnalyticsFailure(area: .costs, message: "合成失败：查询权限不足，请检查组织查询 Key 后刷新重试。")])
        let unconfigured = ProviderAnalyticsSource(id: "unconfigured", gatewayIds: ["default"], providerIds: ["unconfigured"], providerNames: ["尚未配置查询的 API 提供商"], kind: .anthropicOrganization, identityKey: nil, profileIdentityKey: nil, organizationId: nil, label: "Anthropic API", state: .unconfigured, scope: .organization, scopeId: nil, rangeStartAtMs: nil, rangeEndAtMs: nil, observedAtMs: nil, dataRefreshedAtMs: nil, creditsObservedAtMs: nil, resetCountObservedAtMs: nil, resetGrantsObservedAtMs: nil, profileObservedAtMs: nil, modelUsageObservedAtMs: nil, stale: false, refreshing: false, staleAreas: [], usage: nil, modelUsage: nil, costs: nil, profile: nil, credits: nil, bankedResets: nil, failures: [])
        var secondOrganization = organization
        secondOrganization.id = "second-organization"
        secondOrganization.providerIds = ["api-second"]
        secondOrganization.providerNames = ["第二组织 API（合成）"]
        secondOrganization.identityKey = "synthetic-second-org"
        secondOrganization.organizationId = "second-demo"
        secondOrganization.label = "OpenAI Platform 组织 second-demo"
        secondOrganization.scopeId = "second-demo"
        secondOrganization.rangeEndAtMs = end - 3_600_000
        secondOrganization.state = .available
        secondOrganization.stale = false
        secondOrganization.staleAreas = []
        secondOrganization.failures = []
        secondOrganization.usage = ProviderAnalyticsUsage(inputTokens: 1_000_000, outputTokens: 100_000, requests: 80, cachedInputTokens: nil, cacheCreationInputTokens: nil)
        secondOrganization.modelUsage = nil
        secondOrganization.costs = [BilledCost(amount: 9.5, currency: "USD")]
        var oldOrganization = organization
        oldOrganization.observedAtMs = now - 86_400_000
        oldOrganization.rangeEndAtMs = end - 86_400_000
        secondOrganization.observedAtMs = now - 1_800_000
        let total = ProviderAnalyticsOrganizationTotal(services: [.openAi], organizationIds: ["report-demo", "second-demo"], providerIds: ["api-root", "api-second"], scope: .organization, scopeIds: [], rangeStartAtMs: start, rangeEndAtMs: nil, rangeEndMinAtMs: end - 86_400_000, rangeEndMaxAtMs: end - 3_600_000, rangeIsHeterogeneous: true, inputTokens: 6_000_000, outputTokens: 940_000, usageSourceCount: 2, sourceCount: 2, costs: [BilledCost(amount: 9.5, currency: "USD")], costSourceCount: 1)
        let profileTotal = ProviderAnalyticsChatgptProfileTotal(profileCount: 1, profileReportedCount: 1, lifetimeTokens: 1_524_000, lifetimeSourceCount: 1, dailyReportedProfileCount: 1, daily: [ProviderAnalyticsDailyTotal(date: "2023-11-13", tokens: 0, sourceCount: 1), ProviderAnalyticsDailyTotal(date: "2023-11-14", tokens: 32_001, sourceCount: 1)])
        let report = ProviderAnalyticsReport(observedAtMs: now, sources: [subscription, oldOrganization, secondOrganization, unconfigured], chatgptProfileTotals: profileTotal, organizationTotals: [total], comparisonSourceIds: ["subscription", "organization", "second-organization"])
        return report
    }
}
#endif
