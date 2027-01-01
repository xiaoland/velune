use super::super::sum;
use crate::{Error, analytics::AnalyticsRow};
use velune_application_api::{PromptBreakdown, PromptItem, PromptPart};
use velune_gateway::analytics::{Piece, PromptMeasure};

pub(super) const DEFAULT_WINDOW: u64 = 200_000;

fn category(piece: Piece) -> &'static str {
    use Piece::*;
    match piece {
        System | Developer | Environment => "system",
        Tool | Mcp => "tools",
        Skill => "skills",
        Instruction | Reminder => "memory",
        File | Image => "files",
        Result => "results",
        User | Assistant | Call | Reasoning => "chat",
    }
}

// Round as in Magpie, assigning any residual to the largest component.
// Very small counts can leave multiple equal components rounded upwards.
fn scale(values: impl Iterator<Item = u64>, target: u64, base: u64) -> Vec<u64> {
    let mut scaled: Vec<_> = values.map(|v| rounded(v, target, base)).collect();
    let total = scaled.iter().map(|&n| u128::from(n)).sum::<u128>();
    if total < u128::from(target) {
        if let Some(big) = scaled.iter_mut().max() {
            *big += target - total as u64;
        }
    } else {
        let mut excess = (total - u128::from(target)) as u64;
        while excess > 0 {
            let Some(big) = scaled.iter_mut().max() else {
                break;
            };
            let n = excess.min(*big);
            *big -= n;
            excess -= n;
        }
    }
    scaled
}
fn rounded(n: u64, target: u64, base: u64) -> u64 {
    ((u128::from(n) * u128::from(target) + u128::from(base / 2)) / u128::from(base)) as u64
}

pub(crate) fn breakdown(
    row: &AnalyticsRow,
    turn_window: Option<u64>,
) -> Result<Option<(PromptBreakdown, bool)>, Error> {
    let Some(json) = &row.prompt_json else {
        return Ok(None);
    };
    let raw: PromptMeasure =
        serde_json::from_str(json).map_err(|_| Error::invalid("提示词构成记录无效"))?;
    let mut parts: Vec<PromptPart> = Vec::new();
    let mut estimate = 0;
    for (piece, item) in raw.pieces {
        if item.tokens == 0 {
            continue;
        }
        estimate = sum(estimate, item.tokens)?;
        let kind = category(piece);
        if parts.last().is_none_or(|p| p.kind != kind) {
            parts.push(PromptPart {
                kind: kind.into(),
                ..Default::default()
            });
        }
        let part = parts.last_mut().unwrap();
        part.tokens += item.tokens;
        part.items.push(PromptItem {
            kind: format!("{piece:?}"),
            tokens: item.tokens,
            count: item.count,
            largest: item.largest.min(item.tokens),
        });
    }
    if estimate == 0 {
        return Ok(None);
    }
    let counted = row.input_tokens.filter(|n| *n > 0);
    let tokens = counted.unwrap_or(estimate);
    let window = raw
        .window
        .map(u64::from)
        .filter(|n| *n > 0)
        .or(turn_window.filter(|n| *n > 0));
    // A previous_response_id can refer to history absent from this request.
    // Never spread its entire cost over the visible prompt. Magpie treats an
    // unexplained excess of at least 2x AND 1024 tokens as upstream input.
    let extra = tokens.saturating_sub(estimate);
    if (raw.held && extra > 0) || (extra >= estimate && extra >= 1024) {
        parts.push(PromptPart {
            kind: if raw.held { "held" } else { "upstream" }.into(),
            tokens: extra,
            items: vec![],
        });
    } else if tokens != estimate {
        let targets = scale(parts.iter().map(|p| p.tokens), tokens, estimate);
        for (part, target) in parts.iter_mut().zip(targets) {
            let sizes = scale(part.items.iter().map(|p| p.tokens), target, part.tokens);
            for (item, n) in part.items.iter_mut().zip(sizes) {
                item.largest = rounded(item.largest, n, item.tokens).min(n);
                item.tokens = n;
            }
            part.tokens = target;
        }
    }
    Ok(Some((
        PromptBreakdown {
            tokens,
            counted: counted.is_some(),
            window: window.unwrap_or(DEFAULT_WINDOW),
            assumed_window: window.is_none(),
            parts,
        },
        raw.side,
    )))
}
