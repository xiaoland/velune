/// Check the draft left by a slash token. Native callers resolve availability
/// and capture the destination from their current editor and window state.
#[uniffi::export]
pub fn composer_slash_allows(
    name: String,
    remaining_text: String,
    has_attachments: bool,
    starts_draft: bool,
    new_target_reuses_draft: bool,
) -> bool {
    match name.as_str() {
        "continue" => !has_attachments && remaining_text.trim().is_empty(),
        "side" | "btw" => starts_draft,
        "new" => !new_target_reuses_draft,
        _ => true,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, uniffi::Enum)]
pub enum ComposerStopKind {
    Stop,
    CancelPreparation,
    CancelDispatch,
    StopRecovery,
    ForceEnd,
}

#[derive(Debug, Eq, PartialEq, uniffi::Record)]
pub struct ComposerStopAction {
    pub kind: ComposerStopKind,
    pub requires_confirmation: bool,
}

#[uniffi::export]
pub fn resolve_composer_stop(
    can_cancel: bool,
    stopping: bool,
    recovering: bool,
    dispatching: bool,
    preparing: bool,
) -> Option<ComposerStopAction> {
    use ComposerStopKind::*;
    let kind = if !can_cancel {
        return None;
    } else if stopping {
        ForceEnd
    } else if recovering {
        StopRecovery
    } else if dispatching {
        CancelDispatch
    } else if preparing {
        CancelPreparation
    } else {
        Stop
    };
    Some(ComposerStopAction {
        kind,
        requires_confirmation: matches!(kind, ForceEnd | StopRecovery),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn continue_requires_empty_draft_after_word_removal() {
        let allowed = |text: &str, attachments| {
            composer_slash_allows("continue".into(), text.into(), attachments, false, false)
        };
        assert!(allowed(" \t\n\u{3000}", false));
        assert!(!allowed("又一条消息", false));
        assert!(!allowed("", true));
    }

    #[test]
    fn new_requires_a_distinct_destination_and_side_starts_the_draft() {
        let allowed = |name: &str, start, reuses| {
            composer_slash_allows(name.into(), "text".into(), true, start, reuses)
        };
        assert!(!allowed("new", true, true));
        assert!(allowed("new", false, false));
        for alias in ["side", "btw"] {
            assert!(allowed(alias, true, false));
            assert!(!allowed(alias, false, false));
        }
    }

    #[test]
    fn stop_confirmation_follows_the_effect_of_the_request() {
        use ComposerStopKind::*;
        assert_eq!(resolve_composer_stop(false, true, true, true, true), None);
        for (flags, kind, requires_confirmation) in [
            ((false, false, false, false), Stop, false),
            ((false, false, false, true), CancelPreparation, false),
            ((false, false, true, true), CancelDispatch, false),
            ((false, true, true, true), StopRecovery, true),
            ((true, true, true, true), ForceEnd, true),
        ] {
            assert_eq!(
                resolve_composer_stop(true, flags.0, flags.1, flags.2, flags.3),
                Some(ComposerStopAction {
                    kind,
                    requires_confirmation
                })
            );
        }
    }
}
