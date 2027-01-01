use proc_macro2::{TokenStream, TokenTree};
use quote::ToTokens;
use syn::{
    Attribute, Fields, ItemMacro, ItemType, Type, Variant,
    parse::{Parse, ParseStream, Parser},
    punctuated::Punctuated,
    token::Comma,
    visit::{self, Visit},
};

pub(super) struct Shape {
    pub text: String,
    pub references: Vec<Vec<String>>,
}

impl Shape {
    pub fn alias(item: &ItemType) -> Self {
        let mut shape = Self::new("type", &item.attrs);
        shape.add_type(&item.ty);
        shape
    }

    pub fn record(item: &syn::ItemStruct) -> Self {
        let mut shape = Self::new("struct", &item.attrs);
        shape.add_fields(&item.fields);
        shape
    }

    pub fn enumeration(attrs: &[Attribute], variants: impl IntoIterator<Item = Variant>) -> Self {
        let mut shape = Self::new("enum", attrs);
        for variant in variants {
            if skipped(&variant.attrs) {
                continue;
            }
            shape.text.push_str(&format!(
                " {}{}",
                serde_attrs(&variant.attrs),
                variant.ident
            ));
            shape.add_fields(&variant.fields);
        }
        shape
    }

    fn new(kind: &str, attrs: &[Attribute]) -> Self {
        Self {
            text: format!("{}{}", serde_attrs(attrs), kind),
            references: Vec::new(),
        }
    }

    fn add_fields(&mut self, fields: &Fields) {
        let (open, close) = match fields {
            Fields::Named(_) => ("{", "}"),
            Fields::Unnamed(_) => ("(", ")"),
            Fields::Unit => return,
        };
        self.text.push_str(open);
        let mut fields: Vec<_> = fields.iter().filter(|f| !skipped(&f.attrs)).collect();
        // Named JSON properties have no ordering contract. Tuple positions do.
        if fields.first().is_some_and(|field| field.ident.is_some()) {
            fields.sort_by_key(|field| field.ident.as_ref().map(ToString::to_string));
        }
        for field in fields {
            self.text.push_str(&serde_attrs(&field.attrs));
            if let Some(name) = &field.ident {
                self.text.push_str(&format!("{name}:"));
            }
            self.add_type(&field.ty);
            self.text.push(',');
        }
        self.text.push_str(close);
    }

    fn add_type(&mut self, ty: &Type) {
        self.text.push_str(&ty.to_token_stream().to_string());
        References(&mut self.references).visit_type(ty);
    }
}

fn serde_attrs(attrs: &[Attribute]) -> String {
    attrs
        .iter()
        .filter(|attr| wire_attribute(attr))
        .map(|attr| attr.to_token_stream().to_string() + " ")
        .collect()
}

// Compare the JSON a peer sends. Input aliases accept additional spellings but
// do not change that JSON. Keep mixed or unrecognized attributes conservatively.
fn wire_attribute(attr: &Attribute) -> bool {
    let args = || attr.parse_args_with(Punctuated::<syn::Meta, Comma>::parse_terminated);
    if attr.path().is_ident("serde") {
        return !args().is_ok_and(|items| {
            !items.is_empty() && items.iter().all(|item| item.path().is_ident("alias"))
        });
    }
    if attr.path().is_ident("cfg_attr") {
        return !args()
            .is_ok_and(|items| items.len() > 1 && items.iter().skip(1).all(non_wire_annotation));
    }
    attr.path().is_ident("cfg")
}

fn non_wire_annotation(item: &syn::Meta) -> bool {
    let syn::Meta::List(list) = item else {
        return false;
    };
    list.path.is_ident("schemars")
        || (list.path.is_ident("uniffi")
            && list
                .parse_args::<syn::Ident>()
                .is_ok_and(|arg| arg == "default"))
        || (list.path.is_ident("derive")
            && list
                .parse_args_with(syn::Path::parse_mod_style)
                .is_ok_and(|path| {
                    path.segments.len() == 2
                        && path.segments[0].ident == "schemars"
                        && path.segments[1].ident == "JsonSchema"
                }))
}

fn skipped(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|attr| {
        attr.path().is_ident("serde")
            && attr
                .parse_args_with(Punctuated::<syn::Meta, Comma>::parse_terminated)
                .is_ok_and(|items| items.iter().any(|item| item.path().is_ident("skip")))
    })
}

struct References<'a>(&'a mut Vec<Vec<String>>);

impl<'ast> Visit<'ast> for References<'_> {
    fn visit_type_path(&mut self, ty: &'ast syn::TypePath) {
        self.0.push(
            ty.path
                .segments
                .iter()
                .map(|part| part.ident.to_string())
                .collect(),
        );
        visit::visit_type_path(self, ty);
    }
}

// Command and Response are declared by two existing enum-generating macros.
// Read the variant lists at their invocations and the serde attributes plus
// extra variants from the actual enum template inside the macro definition.
struct Domains(Vec<Variant>);

impl Parse for Domains {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let mut variants = Vec::new();
        while !input.is_empty() {
            input.parse::<syn::Ident>()?;
            let content;
            syn::braced!(content in input);
            variants.extend(Punctuated::<Variant, Comma>::parse_terminated(&content)?);
        }
        Ok(Self(variants))
    }
}

pub(super) fn expanded_enum(
    name: &str,
    definition: &ItemMacro,
    invocation: &ItemMacro,
) -> Result<Shape, String> {
    let (attrs, extra) = enum_template(name, definition.mac.tokens.clone())
        .ok_or_else(|| format!("cannot find the {name} enum in its macro"))?;
    let mut variants: Vec<Variant> = if name == "Command" {
        syn::parse2::<Domains>(invocation.mac.tokens.clone())
            .map_err(|error| error.to_string())?
            .0
    } else {
        Punctuated::<Variant, Comma>::parse_terminated
            .parse2(invocation.mac.tokens.clone())
            .map_err(|error| error.to_string())?
            .into_iter()
            .collect()
    };
    variants.extend(
        Punctuated::<Variant, Comma>::parse_terminated
            .parse2(extra)
            .map_err(|error| format!("cannot read additional {name} variants: {error}"))?,
    );
    Ok(Shape::enumeration(&attrs, variants))
}

fn enum_template(name: &str, stream: TokenStream) -> Option<(Vec<Attribute>, TokenStream)> {
    let tokens: Vec<_> = stream.into_iter().collect();
    for (index, token) in tokens.iter().enumerate() {
        if let TokenTree::Group(group) = token
            && let Some(found) = enum_template(name, group.stream())
        {
            return Some(found);
        }
        if token.to_string() != "enum" || tokens.get(index + 1)?.to_string() != name {
            continue;
        }
        let TokenTree::Group(body) = tokens.get(index + 2)? else {
            return None;
        };
        let mut start = index;
        if start > 0 && tokens[start - 1].to_string() == "pub" {
            start -= 1;
        }
        let end = start;
        while start >= 2 && tokens[start - 2].to_string() == "#" {
            start -= 2;
        }
        let attrs = Attribute::parse_outer
            .parse2(tokens[start..end].iter().cloned().collect())
            .ok()?;
        let body: Vec<_> = body.stream().into_iter().collect();
        // The first repetition is the injected invocation. All following
        // tokens are ordinary Rust variants and must be traced as well.
        if body.first()?.to_string() != "$" {
            return None;
        }
        let end = body
            .iter()
            .skip(2)
            .position(|token| matches!(token.to_string().as_str(), "*" | "+" | "?"))?
            + 3;
        return Some((attrs, body[end..].iter().cloned().collect()));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_cannot_mask_changes_to_the_emitted_json() {
        let base = Shape::record(&syn::parse_quote!(
            struct Example {
                count: u32,
            }
        ));
        let annotated = Shape::record(&syn::parse_quote! {
            #[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
            struct Example {
                #[serde(alias = "number")]
                #[cfg_attr(feature = "server", schemars(rename = "number"))]
                #[cfg_attr(not(target_os = "windows"), uniffi(default))]
                count: u32,
            }
        });
        assert_eq!(base.text, annotated.text);
        for changed in [
            syn::parse_quote!(
                struct Example {
                    #[serde(rename = "number", alias = "n")]
                    count: u32,
                }
            ),
            syn::parse_quote!(
                struct Example {
                    #[cfg_attr(feature = "server", serde(skip))]
                    count: u32,
                }
            ),
            syn::parse_quote!(
                struct Example {
                    #[cfg(feature = "server")]
                    count: u32,
                }
            ),
            syn::parse_quote!(
                struct Example {
                    count: u64,
                }
            ),
        ] {
            assert_ne!(base.text, Shape::record(&changed).text);
        }
    }
}
