use super::*;

pub struct Track {
    pub device: Option<String>,
    pub by: TrackBy,
    pub max_wait_secs: Option<u64>,
    pub background: bool,
}

pub enum TrackBy {
    Turns(Vec<String>),
    Key(String),
}

#[derive(Deserialize, JsonSchema)]
#[serde(untagged, deny_unknown_fields)]
pub(super) enum Input {
    Turns {
        device: Option<String>,
        #[schemars(length(min = 1, max = 32))]
        turn_refs: Vec<String>,
        #[schemars(range(max = 600))]
        max_wait_secs: Option<u64>,
        #[serde(default, deserialize_with = "foreground")]
        #[schemars(extend("const"=false))]
        background: bool,
    },
    ByKey {
        device: Option<String>,
        idempotency_key: String,
        #[schemars(range(max = 600))]
        max_wait_secs: Option<u64>,
        #[serde(default, deserialize_with = "foreground")]
        #[schemars(extend("const"=false))]
        background: bool,
    },
    Background {
        device: Option<String>,
        turn_refs: [String; 1],
        #[schemars(extend("const"=true))]
        background: bool,
    },
}

// Reject true during branch selection so only the single-reference form
// can deserialize it. The untagged variants otherwise overlap.
fn foreground<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<bool, D::Error> {
    match bool::deserialize(d)? {
        false => Ok(false),
        true => Err(serde::de::Error::custom("expected foreground tracking")),
    }
}

pub(super) fn decode(mut args: Value) -> std::result::Result<Track, Validation> {
    if let Some(fields) = args.as_object_mut() {
        fields.retain(|k, v| {
            !v.is_null()
                || !matches!(
                    k.as_str(),
                    "turn_refs" | "idempotency_key" | "max_wait_secs"
                )
        });
    }
    let track = match parse(args)? {
        Input::Turns {
            device,
            turn_refs,
            max_wait_secs,
            background,
        } => {
            if !(1..=32).contains(&turn_refs.len()) {
                return Err(Validation {
                    path: "turn_refs",
                    reason: "invalid_length",
                });
            }
            Track {
                device,
                by: TrackBy::Turns(turn_refs),
                max_wait_secs,
                background,
            }
        }
        Input::ByKey {
            device,
            idempotency_key,
            max_wait_secs,
            background,
        } => Track {
            device,
            by: TrackBy::Key(idempotency_key),
            max_wait_secs,
            background,
        },
        Input::Background {
            device,
            turn_refs,
            background,
        } => Track {
            device,
            by: TrackBy::Turns(turn_refs.into()),
            max_wait_secs: None,
            background,
        },
    };
    if track.max_wait_secs.is_some_and(|s| s > 600) {
        return Err(Validation {
            path: "max_wait_secs",
            reason: "invalid_value",
        });
    }
    Ok(track)
}
