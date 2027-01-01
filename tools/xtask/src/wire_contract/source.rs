use super::{
    VERSION_NAME,
    schema::{self, Shape},
};
use quote::ToTokens;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};
use syn::{Item, ItemMacro, UseTree};

type Imports = BTreeMap<String, Vec<Vec<String>>>;

#[derive(Default)]
struct Module {
    imports: Imports,
    globs: Vec<Vec<String>>,
}

#[derive(Default)]
pub(super) struct Sources {
    modules: BTreeMap<String, Module>,
    shapes: BTreeMap<String, Shape>,
    macros: BTreeMap<String, ItemMacro>,
    invocations: Vec<(String, String, ItemMacro)>,
    version: Option<u16>,
}

impl Sources {
    pub fn load(root: &Path) -> Result<Self, String> {
        let mut sources = Self::default();
        // These are the local crates used by velune-remote's wire payloads.
        // A new unresolved type fails the check instead of truncating the graph.
        for package in [
            "remote",
            "application-api",
            "conversation",
            "ai",
            "telemetry",
            "mcp",
        ] {
            let directory = root.join("packages").join(package).join("src");
            let module = format!("velune_{}", package.replace('-', "_"));
            sources.load_file(&module, &directory.join("lib.rs"), &directory)?;
        }
        for (module, name, invocation) in std::mem::take(&mut sources.invocations) {
            let (wire, definition) = match name.as_str() {
                "command_domains" => ("Command", "command_domains"),
                "responses" => ("Response", "responses"),
                _ => continue,
            };
            let definition = sources
                .macros
                .get(definition)
                .ok_or_else(|| format!("missing macro definition {definition}"))?;
            let shape = schema::expanded_enum(wire, definition, &invocation)?;
            sources.shapes.insert(format!("{module}::{wire}"), shape);
        }
        Ok(sources)
    }

    fn load_file(&mut self, module: &str, file: &Path, directory: &Path) -> Result<(), String> {
        let text = std::fs::read_to_string(file)
            .map_err(|error| format!("{}: {error}", file.display()))?;
        let syntax =
            syn::parse_file(&text).map_err(|error| format!("{}: {error}", file.display()))?;
        self.load_items(module, directory, syntax.items)
    }

    fn load_items(
        &mut self,
        module: &str,
        directory: &Path,
        items: Vec<Item>,
    ) -> Result<(), String> {
        self.modules.entry(module.into()).or_default();
        for item in items {
            match item {
                Item::Mod(item) => {
                    if item.attrs.iter().any(|attr| {
                        attr.path().is_ident("cfg")
                            && attr.meta.to_token_stream().to_string() == "cfg (test)"
                    }) {
                        continue;
                    }
                    let name = item.ident.to_string();
                    let child = format!("{module}::{name}");
                    let child_directory = directory.join(&name);
                    if let Some((_, items)) = item.content {
                        self.load_items(&child, &child_directory, items)?;
                    } else {
                        let direct = directory.join(format!("{name}.rs"));
                        let file = if direct.exists() {
                            direct
                        } else {
                            child_directory.join("mod.rs")
                        };
                        self.load_file(&child, &file, &child_directory)?;
                    }
                }
                Item::Use(item) => {
                    let scope = self.modules.get_mut(module).expect("loaded module");
                    Self::imports(scope, Vec::new(), &item.tree);
                }
                Item::Enum(item) => {
                    let shape = Shape::enumeration(&item.attrs, item.variants);
                    self.shapes
                        .insert(format!("{module}::{}", item.ident), shape);
                }
                Item::Struct(item) => {
                    self.shapes
                        .insert(format!("{module}::{}", item.ident), Shape::record(&item));
                }
                Item::Type(item) => {
                    self.shapes
                        .insert(format!("{module}::{}", item.ident), Shape::alias(&item));
                }
                Item::Macro(item) => {
                    if let Some(name) = &item.ident {
                        if matches!(name.to_string().as_str(), "command_domains" | "responses") {
                            self.macros.insert(name.to_string(), item);
                        }
                    } else if let Some(name) = item.mac.path.segments.last()
                        && matches!(
                            name.ident.to_string().as_str(),
                            "command_domains" | "responses"
                        )
                    {
                        self.invocations
                            .push((module.into(), name.ident.to_string(), item));
                    }
                }
                Item::Const(item)
                    if module == "velune_remote::protocol" && item.ident == VERSION_NAME =>
                {
                    if let syn::Expr::Lit(syn::ExprLit {
                        lit: syn::Lit::Int(value),
                        ..
                    }) = *item.expr
                    {
                        self.version =
                            Some(value.base10_parse().map_err(|error| error.to_string())?);
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn imports(module: &mut Module, mut prefix: Vec<String>, tree: &UseTree) {
        match tree {
            UseTree::Path(path) => {
                prefix.push(path.ident.to_string());
                Self::imports(module, prefix, &path.tree);
            }
            UseTree::Name(name) => {
                let name = name.ident.to_string();
                if name == "self" {
                    if let Some(alias) = prefix.last() {
                        module
                            .imports
                            .entry(alias.clone())
                            .or_default()
                            .push(prefix);
                    }
                } else {
                    prefix.push(name.clone());
                    module.imports.entry(name).or_default().push(prefix);
                }
            }
            UseTree::Rename(rename) => {
                if rename.ident != "self" {
                    prefix.push(rename.ident.to_string());
                }
                module
                    .imports
                    .entry(rename.rename.to_string())
                    .or_default()
                    .push(prefix);
            }
            UseTree::Glob(_) => module.globs.push(prefix),
            UseTree::Group(group) => {
                for item in &group.items {
                    Self::imports(module, prefix.clone(), item);
                }
            }
        }
    }

    pub fn application_wire_version(&self) -> Result<u16, String> {
        self.version
            .ok_or_else(|| format!("cannot read {VERSION_NAME}"))
    }

    pub fn contract(&self, roots: &[&str]) -> Result<BTreeMap<String, String>, String> {
        let mut declarations = BTreeMap::new();
        let mut pending: Vec<String> = roots.iter().map(|name| (*name).into()).collect();
        while let Some(name) = pending.pop() {
            if declarations.contains_key(&name) {
                continue;
            }
            let shape = self
                .shapes
                .get(&name)
                .ok_or_else(|| format!("missing wire declaration {name}"))?;
            let (module, _) = name.rsplit_once("::").expect("qualified declaration");
            let mut resolved_references = Vec::new();
            for reference in &shape.references {
                let Some(resolved) = self.resolve(module, reference, &mut BTreeSet::new())? else {
                    if builtin(reference) {
                        continue;
                    }
                    return Err(format!(
                        "Cannot resolve wire type {} in {name}",
                        reference.join("::")
                    ));
                };
                resolved_references.push(resolved.clone());
                if self.shapes.contains_key(&resolved) {
                    pending.push(resolved);
                } else if !external(&resolved) {
                    return Err(format!(
                        "Wire type {} in {name} resolves to a module, {resolved}",
                        reference.join("::")
                    ));
                }
            }
            // Include resolved paths: changing an import can change the wire
            // payload even when the field declaration itself is unchanged.
            let shape = format!("{} -> [{}]", shape.text, resolved_references.join(", "));
            declarations.insert(name, shape);
        }
        Ok(declarations)
    }

    fn resolve(
        &self,
        module: &str,
        path: &[String],
        seen: &mut BTreeSet<(String, Vec<String>)>,
    ) -> Result<Option<String>, String> {
        if path.is_empty() {
            return Ok(Some(module.into()));
        }
        let key = (module.into(), path.to_vec());
        if !seen.insert(key.clone()) {
            return Ok(None);
        }
        let result = self.resolve_inner(module, path, seen);
        seen.remove(&key);
        result
    }

    fn resolve_inner(
        &self,
        module: &str,
        path: &[String],
        seen: &mut BTreeSet<(String, Vec<String>)>,
    ) -> Result<Option<String>, String> {
        let first = path[0].as_str();
        let tail = &path[1..];
        let base = match first {
            "crate" => Some(module.split("::").next().unwrap_or(module).into()),
            "self" => Some(module.into()),
            "super" => module.rsplit_once("::").map(|(parent, _)| parent.into()),
            name if self.modules.contains_key(name) || external(name) => Some(name.into()),
            name => self.lookup(module, name, seen)?,
        };
        let Some(base) = base else { return Ok(None) };
        if tail.is_empty() {
            return Ok(Some(base));
        }
        if external(&base) {
            return Ok(Some(format!("{base}::{}", tail.join("::"))));
        }
        self.resolve(&base, tail, seen)
    }

    fn lookup(
        &self,
        module: &str,
        name: &str,
        seen: &mut BTreeSet<(String, Vec<String>)>,
    ) -> Result<Option<String>, String> {
        let local = format!("{module}::{name}");
        if self.shapes.contains_key(&local) || self.modules.contains_key(&local) {
            return Ok(Some(local));
        }
        let Some(scope) = self.modules.get(module) else {
            return Ok(None);
        };
        let mut matches = BTreeSet::new();
        if let Some(imports) = scope.imports.get(name) {
            for import in imports {
                if let Some(found) = self.resolve(module, import, seen)? {
                    matches.insert(found);
                }
            }
        } else {
            for glob in &scope.globs {
                if let Some(base) = self.resolve(module, glob, seen)?
                    && self.modules.contains_key(&base)
                    && let Some(found) = self.resolve(&base, &[name.into()], seen)?
                {
                    matches.insert(found);
                }
            }
        }
        if matches.len() > 1 {
            return Err(format!(
                "Ambiguous wire type {name} in {module}: {matches:?}"
            ));
        }
        Ok(matches.into_iter().next())
    }
}

fn external(name: &str) -> bool {
    // External wire types are represented by their Rust type. Their serde
    // implementations are supplied by the locked third-party dependency.
    matches!(
        name.split("::").next(),
        Some("std" | "core" | "alloc" | "serde_json" | "url" | "chrono" | "iroh" | "uuid")
    )
}

fn builtin(path: &[String]) -> bool {
    path.len() == 1
        && matches!(
            path[0].as_str(),
            "String"
                | "str"
                | "bool"
                | "char"
                | "u8"
                | "u16"
                | "u32"
                | "u64"
                | "u128"
                | "i8"
                | "i16"
                | "i32"
                | "i64"
                | "i128"
                | "usize"
                | "isize"
                | "f32"
                | "f64"
                | "Option"
                | "Result"
                | "Vec"
                | "Box"
                | "T"
        )
}
