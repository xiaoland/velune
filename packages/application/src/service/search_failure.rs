use crate::{Failure, FailureClass};

/// Names each source that the search could not finish reading, and what was missing, so the problem
/// record explains itself without the runtime logs.
pub(super) fn unsettled_search_failure(pending: &[crate::SearchPending]) -> Failure {
    use crate::HistoryReadStage;
    let describe = |source: &crate::SearchPending| {
        let (stage, reason) = match source.stage {
            HistoryReadStage::Index => ("目录索引", "尚未扫描完成，也没有记录到读取失败"),
            HistoryReadStage::Summary => ("会话摘要", "仍有会话未读取到摘要，也没有记录到读取失败"),
            HistoryReadStage::Archive => {
                ("归档列表", "尚未取得该来源的归档列表，也没有记录到读取失败")
            }
            HistoryReadStage::LinkedSegment => {
                ("关联会话片段", "仍有关联片段未读取，也没有记录到读取失败")
            }
            HistoryReadStage::Lookup => ("会话查找", "查找未完成，也没有记录到读取失败"),
        };
        let count = source
            .conversation_ids
            .as_ref()
            .map_or(String::new(), |ids| format!("（{} 个会话）", ids.len()));
        format!("来源 {} 的{stage}{count}{reason}", source.runtime_id)
    };
    let detail = pending.iter().map(describe).collect::<Vec<_>>().join("；");
    let mut failure = Failure::new(
        FailureClass::Unavailable,
        format!("搜索未能补齐全部历史，重试后仍有来源未读完：{detail}"),
    )
    .with_code("search_coverage_unsettled");
    failure.diagnostics = failure.diagnostics.clone().context(
        &failure.message.clone(),
        &format!("pending sources after one retry: {pending:?}"),
    );
    failure
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{HistoryReadStage, SearchPending};

    #[test]
    fn the_problem_names_the_source_the_stage_and_the_missing_count() {
        let failure = unsettled_search_failure(&[SearchPending {
            runtime_id: "codex-main".into(),
            stage: HistoryReadStage::Archive,
            conversation_ids: Some(vec!["a".into(), "b".into()]),
        }]);
        assert_eq!(failure.code, "search_coverage_unsettled");
        assert!(
            failure.message.contains("codex-main"),
            "{}",
            failure.message
        );
        assert!(failure.message.contains("归档列表"), "{}", failure.message);
        assert!(failure.message.contains("2 个会话"), "{}", failure.message);
    }
}
