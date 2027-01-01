use super::*;

fn rule(
    id: &str,
    condition: AssemblyCondition,
    effect: AssemblyEffect,
    ids: &[&str],
) -> AssemblyRule {
    AssemblyRule {
        id: id.into(),
        name: id.into(),
        condition,
        effect,
        template_ids: ids.iter().map(|id| (*id).to_owned()).collect(),
    }
}

fn only(field: &str, value: &str) -> AssemblyCondition {
    let mut condition = AssemblyCondition::default();
    let value = Some(value.to_owned());
    match field {
        "project" => condition.project = value,
        "agent" => condition.agent_kind = value,
        "provider" => condition.provider = value,
        "model" => condition.model = value,
        _ => condition.device = value,
    }
    condition
}

fn context() -> AssemblyContext {
    AssemblyContext {
        project: Some("p1".into()),
        agent_kind: Some("claude".into()),
        provider: Some("anthropic".into()),
        model: Some("opus".into()),
        device: Some("mac".into()),
        runtime_id: Some("work".into()),
    }
}

fn verdict(decisions: &[AssemblyDecision], id: &str) -> Option<(bool, AssemblySource)> {
    decisions
        .iter()
        .find(|decision| decision.template_id == id)
        .map(|decision| (decision.enabled, decision.source.clone()))
}

fn from_rule(id: &str) -> AssemblySource {
    AssemblySource::Rule { rule_id: id.into() }
}

#[test]
fn more_specific_condition_beats_a_broader_one_even_when_broader_disables() {
    let broad = rule(
        "broad",
        AssemblyCondition::default(),
        AssemblyEffect::Disable,
        &["t"],
    );
    let narrow = rule(
        "narrow",
        only("project", "p1"),
        AssemblyEffect::Enable,
        &["t"],
    );
    for rules in [vec![broad.clone(), narrow.clone()], vec![narrow, broad]] {
        let decisions = evaluate_assembly(&rules, &[], &context());
        assert_eq!(verdict(&decisions, "t"), Some((true, from_rule("narrow"))));
    }
}

#[test]
fn equal_specificity_lets_disable_win_regardless_of_order() {
    let enable = rule(
        "a-enable",
        only("model", "opus"),
        AssemblyEffect::Enable,
        &["t"],
    );
    let disable = rule(
        "b-disable",
        only("provider", "anthropic"),
        AssemblyEffect::Disable,
        &["t"],
    );
    for rules in [vec![enable.clone(), disable.clone()], vec![disable, enable]] {
        let decisions = evaluate_assembly(&rules, &[], &context());
        assert_eq!(
            verdict(&decisions, "t"),
            Some((false, from_rule("b-disable")))
        );
    }
}

#[test]
fn manual_override_beats_every_rule_in_both_directions() {
    let rules = [
        rule(
            "off",
            AssemblyCondition {
                project: Some("p1".into()),
                model: Some("opus".into()),
                ..Default::default()
            },
            AssemblyEffect::Disable,
            &["x"],
        ),
        rule("on", only("project", "p1"), AssemblyEffect::Enable, &["y"]),
    ];
    let overrides = [
        AssemblyOverride {
            template_id: "x".into(),
            enabled: true,
        },
        AssemblyOverride {
            template_id: "y".into(),
            enabled: false,
        },
        AssemblyOverride {
            template_id: "z".into(),
            enabled: true,
        },
    ];
    let decisions = evaluate_assembly(&rules, &overrides, &context());
    assert_eq!(
        verdict(&decisions, "x"),
        Some((true, AssemblySource::Manual))
    );
    assert_eq!(
        verdict(&decisions, "y"),
        Some((false, AssemblySource::Manual))
    );
    assert_eq!(
        verdict(&decisions, "z"),
        Some((true, AssemblySource::Manual))
    );
}

#[test]
fn rule_that_does_not_match_the_context_says_nothing() {
    let rules = [rule(
        "other",
        only("project", "p2"),
        AssemblyEffect::Enable,
        &["t"],
    )];
    assert!(evaluate_assembly(&rules, &[], &context()).is_empty());
    let unset = AssemblyContext::default();
    let rules = [rule(
        "needs-model",
        only("model", "opus"),
        AssemblyEffect::Enable,
        &["t"],
    )];
    assert!(evaluate_assembly(&rules, &[], &unset).is_empty());
}

#[test]
fn changing_model_re_evaluates_to_a_different_result() {
    let rules = [
        rule(
            "base",
            AssemblyCondition::default(),
            AssemblyEffect::Disable,
            &["heavy"],
        ),
        rule(
            "opus-only",
            only("model", "opus"),
            AssemblyEffect::Enable,
            &["heavy"],
        ),
    ];
    let mut session = context();
    assert_eq!(
        verdict(&evaluate_assembly(&rules, &[], &session), "heavy"),
        Some((true, from_rule("opus-only")))
    );
    session.model = Some("haiku".into());
    assert_eq!(
        verdict(&evaluate_assembly(&rules, &[], &session), "heavy"),
        Some((false, from_rule("base")))
    );
}

#[test]
fn instance_scope_does_not_enable_another_agent_of_the_same_kind() {
    let mut condition = only("agent", "claude");
    condition.runtime_id = Some("work".into());
    let rules = [rule("work", condition, AssemblyEffect::Enable, &["docs"])];
    assert_eq!(evaluate_assembly(&rules, &[], &context()).len(), 1);
    for id in [Some("personal".into()), None] {
        let other = AssemblyContext {
            runtime_id: id,
            ..context()
        };
        assert!(evaluate_assembly(&rules, &[], &other).is_empty());
    }
    let existing: AssemblyCondition = serde_json::from_str(r#"{"agentKind":"claude"}"#).unwrap();
    assert!(existing.matches(&context()));
}
