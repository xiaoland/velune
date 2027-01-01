// The wire enum must stay flat and in declaration order (including UniFFI).
// Derive the two exhaustive domain views from exactly the same payloads.
// Policy borrows fields. Dispatch consumes them without cloning.
macro_rules! command_domains {
    ($($domain:ident {
        $($(#[$variant_attr:meta])* $variant:ident $({
            $($(#[$field_attr:meta])* $field:ident: $ty:ty),* $(,)?
        })?,)+
    })+) => {
        #[derive(Clone, Serialize, Deserialize, uniffi::Enum)]
        #[serde(tag = "command", content = "parameters", rename_all = "camelCase", deny_unknown_fields)]
        #[allow(clippy::large_enum_variant, reason = "The by-value command shape is shared with the generated bindings")]
        pub enum Command {
            $($($(#[$variant_attr])* $variant $({$($(#[$field_attr])* $field: $ty,)*})?,)+)+
        }

        /// Application-side commands grouped by the owner of their execution.
        pub mod command_groups {
            use super::*;

            #[allow(clippy::large_enum_variant)]
            pub enum Group {
                $($domain($domain),)+
            }

            $(
                #[allow(clippy::large_enum_variant)]
                pub enum $domain {
                    $($variant $({$($field: $ty,)*})?,)+
                }
            )+

            impl Command {
                pub fn into_group(self) -> Group {
                    match self {
                        $($(Self::$variant $({$($field,)*})? =>
                            Group::$domain($domain::$variant $({$($field,)*})?),)+)+
                    }
                }
            }
        }

        mod borrowed {
            use super::*;

            pub(super) enum Group<'a> {
                $($domain($domain<'a>),)+
            }

            $(
                #[allow(clippy::enum_variant_names, reason = "Policy patterns use the original wire command names")]
                #[allow(dead_code, reason = "Policy reads only the fields that affect routing")]
                pub(super) enum $domain<'a> {
                    $($variant $({$($field: &'a $ty,)*})?,)+
                }
            )+

            impl Command {
                pub(super) fn group(&self) -> Group<'_> {
                    match self {
                        $($(Self::$variant $({$($field,)*})? =>
                            Group::$domain($domain::$variant $({$($field,)*})?),)+)+
                    }
                }
            }
        }
    };
}

pub(super) use command_domains;
