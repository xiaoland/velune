use velune_application_api::{HarnessPrompts, HarnessScore};

// Four independently rounded subscores and tag thresholds from
// yetone/magpie@3e5d6c0 internal/gui/context.go (scoreAgent).
pub(super) fn score(r: &mut HarnessPrompts) {
    let window = r.window as f64;
    let errors = r.errors as f64 / r.calls.max(1) as f64;
    let growth = r.growth.unwrap_or(0) as f64 / window;
    let points = |fraction: f64, weight: f64| (fraction.clamp(0., 1.) * weight).round() as u32;
    if let Some(base) = r.baseline {
        let cache = points(r.cache_ratio.map_or(0.5, |v| v / 0.9), 35.);
        let lean = points(1. - (base as f64 / window - 0.05) / 0.25, 25.);
        let pace = points(1. - (growth - 0.01) / 0.05, 20.);
        let reliable = points(1. - errors / 0.2, 20.);
        r.score = Some(HarnessScore {
            cache,
            lean,
            pace,
            reliable,
            total: cache + lean + pace + reliable,
        });
    }
    let total = r.parts.iter().map(|p| p.tokens as f64).sum::<f64>().max(1.);
    let share = |kind: &str| {
        r.parts
            .iter()
            .find(|p| p.kind == kind)
            .map_or(0., |p| p.tokens as f64 / total)
    };
    let mut tag = |key: &str| r.tags.push(key.into());
    if let Some(hit) = r.cache_ratio {
        if hit >= 0.8 {
            tag("cache-friendly")
        } else if hit < 0.4 && r.requests >= 5 {
            tag("cache-misses")
        }
    }
    if let Some(base) = r.baseline {
        let fraction = base as f64 / window;
        if fraction <= 0.06 {
            tag("lean")
        } else if fraction >= 0.2 {
            tag("heavy-start")
        }
        if r.mcp
            .is_some_and(|n| n >= 5000 && n as f64 >= 0.3 * base as f64)
        {
            tag("mcp-heavy")
        }
    }
    if share("results") >= 0.3 {
        tag("tool-heavy")
    }
    if share("files") >= 0.25 {
        tag("file-reader")
    }
    if share("memory") >= 0.1 {
        tag("memory-heavy")
    }
    if growth >= 0.03 {
        tag("fills-fast")
    }
    if r.peak_fill.is_some_and(|v| v >= 0.85) {
        tag("near-full")
    }
    if r.compacts > 0 {
        tag("compacts")
    }
    if r.calls >= 20 && errors < 0.01 {
        tag("steady")
    } else if r.calls >= 5 && errors >= 0.1 {
        tag("flaky")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use velune_application_api::PromptPart;
    #[test]
    fn magpie_score_boundaries_unknown_cache_and_weighted_tags() {
        let mut r = HarnessPrompts {
            window: 100_000,
            calls: 20,
            requests: 20,
            baseline: Some(6000),
            ..Default::default()
        };
        score(&mut r);
        let s = r.score.unwrap();
        assert_eq!(
            (s.total, s.cache, s.lean, s.pace, s.reliable),
            (82, 18, 24, 20, 20)
        );
        assert_eq!(r.tags, ["lean", "steady"]);
        let mut r = HarnessPrompts {
            window: 100_000,
            calls: 10,
            errors: 1,
            requests: 5,
            baseline: Some(20000),
            mcp: Some(6000),
            growth: Some(3000),
            compacts: 1,
            peak_fill: Some(0.85),
            cache_ratio: Some(0.8),
            parts: [("results", 30), ("files", 25), ("memory", 10), ("chat", 35)]
                .into_iter()
                .map(|(kind, tokens)| PromptPart {
                    kind: kind.into(),
                    tokens,
                    items: vec![],
                })
                .collect(),
            ..Default::default()
        };
        score(&mut r);
        let s = r.score.unwrap();
        assert_eq!(
            (s.total, s.cache, s.lean, s.pace, s.reliable),
            (63, 31, 10, 12, 10)
        );
        assert_eq!(
            r.tags,
            [
                "cache-friendly",
                "heavy-start",
                "mcp-heavy",
                "tool-heavy",
                "file-reader",
                "memory-heavy",
                "fills-fast",
                "near-full",
                "compacts",
                "flaky"
            ]
        );
    }
}
