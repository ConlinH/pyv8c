//! Only Rust owns call targets. Names identify capabilities while linking;
//! a V8 callback uses just a slot in this particular immutable plan.
pub(crate) mod access;
pub(crate) mod cache;
pub(crate) mod coverage;
mod data;
mod effects;
pub(super) use effects::EffectInput;
pub(crate) mod model;
mod parameters;
mod properties;
mod registration;
use super::{Arg, Interface, Member, Plan, Slot};
use anyhow::{Context, Result, bail, ensure};
pub(crate) use parameters::{Conversion, Parameter};
pub(crate) use properties::PropertyPolicy;
use pyv8c_idl::{
    IdlPackage,
    definition::{Declaration, Definition, Install, Optionality, Property, Signature, Site, Type},
    exposure::{Descriptor, LinkedSurface, Row, Shape},
};
use pyv8c_web::{Action, Capability};
pub(crate) use registration::unique;
use std::collections::{HashMap, HashSet};

const ABSENT: u32 = u32::MAX;
pub(crate) const PLACEHOLDER: u32 = 0;
pub(crate) const ILLEGAL_CONSTRUCTOR: u32 = 1;
const GLOBAL_THIS: u32 = 2;
const NATIVE: u32 = 3;
const DICTIONARY: u32 = 4;
pub(super) const CALLBACK: u32 = 5;
pub(crate) const SERVICE: u32 = 6;
pub(crate) const DATA: u32 = 7;
pub(crate) const SCRIPT: u32 = 8;

pub(super) fn route(slot: &Slot, interface: &str, key: &str) -> Result<&'static str> {
    Ok(match slot.kind {
        PLACEHOLDER if slot.returns_promise != 0 => "unimplemented_promise",
        PLACEHOLDER => "unimplemented",
        ILLEGAL_CONSTRUCTOR => "illegal_constructor",
        GLOBAL_THIS => "global_reference",
        NATIVE => "rust_value",
        DICTIONARY => "rust_dictionary",
        CALLBACK => "rust_effect",
        DATA => "rust_data",
        SCRIPT => "rust_script",
        SERVICE if crate::api::window::environment::supports(interface, key) => "environment",
        SERVICE => "rust_service",
        other => bail!("unknown route {other}"),
    })
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Realm {
    Window,
    DedicatedWorker,
}

impl Realm {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Window => "Window",
            Self::DedicatedWorker => "DedicatedWorker",
        }
    }
}

pub(super) fn link(package: &IdlPackage, target: Realm) -> Result<Plan> {
    let definitions = package.definitions()?;
    let exposure = package.exposure()?;
    let realm = exposure
        .realms(package)?
        .iter()
        .find(|r| r.name == target.name())
        .with_context(|| format!("missing {} exposure", target.name()))?;
    let root = realm.root()?;
    let global = realm.interfaces[root].link(&definitions, root, root)?;
    let globals: HashMap<_, _> = global.sites[Site::Instance as usize]
        .iter()
        .map(|row| (row.key, row.desc))
        .collect();
    let mut builder = Builder {
        package,
        plan: Plan {
            version: package.chromium_version().to_owned(),
            dom_rules: pyv8c_web::dom::tree::DomRules::for_chromium(package.chromium_version()),
            ..Default::default()
        },
        names: HashMap::new(),
        capabilities: HashMap::new(),
    };
    for entry in pyv8c_web::capabilities() {
        let key = (entry.interface, entry.member, entry.action);
        ensure!(
            builder.capabilities.insert(key, entry).is_none(),
            "duplicate native capability {key:?}"
        );
    }
    // Reserve the empty string even when the first interface has no parent.
    builder.offset("")?;
    let mut ids = HashMap::new();
    for name in realm.interfaces.keys() {
        let mut chain = Vec::new();
        let mut current = name.as_str();
        while !ids.contains_key(current) {
            ensure!(
                chain.len() < 256 && realm.interfaces.contains_key(current),
                "missing or cyclic parent {current}"
            );
            let item = definitions
                .get(current)
                .with_context(|| format!("missing definition {current}"))?;
            chain.push(current);
            let Some(parent) = item.parent.as_deref() else {
                break;
            };
            current = parent;
        }
        for owner in chain.into_iter().rev() {
            let definition = definitions[owner];
            let surface = &realm.interfaces[owner];
            let id = u32::try_from(builder.plan.interfaces.len())?;
            ids.insert(owner, id);
            let parent = definition
                .parent
                .as_deref()
                .map_or(ABSENT, |base| ids[base]);
            let local;
            let linked = if owner == root {
                &global
            } else {
                local = surface.link(&definitions, owner, root)?;
                &local
            };
            ensure!(
                !surface.prototype_only
                    || matches!(
                        definition.object.shape.as_str(),
                        "constructor" | "prototype_only"
                    ),
                "invalid prototype-only surface for {owner}"
            );
            builder
                .interface(
                    definition,
                    linked,
                    parent,
                    globals.get(owner).copied(),
                    surface.prototype_only,
                )
                .with_context(|| format!("{}: link {owner}", package.chromium_version()))?;
        }
    }
    // No global constructor exists for these return types. Their prototype is
    // reachable only through an exposed producer, not via a global property.
    if let Some(&nav) = ids.get("Navigator") {
        let row = &builder.plan.interfaces[nav as usize];
        let members = &builder.plan.members[row.first as usize..][..row.count as usize];
        let name = "DeprecatedStorageQuota";
        if !ids.contains_key(name)
            && definitions.contains_key(name)
            && members.iter().any(|m| {
                matches!(
                    builder.plan.name(m.name),
                    "webkitTemporaryStorage" | "webkitPersistentStorage"
                )
            })
        {
            use pyv8c_idl::exposure::{Entry, Surface};
            let definition = definitions[name];
            ensure!(
                definition.object.shape == "prototype_only",
                "invalid quota shape"
            );
            let surface = Surface {
                prototype_only: true,
                prototype: Some(
                    definition
                        .properties
                        .iter()
                        .filter(|p| p.site == Site::Prototype)
                        .map(|p| Entry::Reference(p.key.reflected().into_owned()))
                        .collect(),
                ),
                ..Default::default()
            };
            let linked = surface.link(&definitions, name, root)?;
            ids.insert(name, builder.plan.interfaces.len().try_into()?);
            builder.interface(definition, &linked, ABSENT, None, true)?;
        }
    }
    builder.plan.global = ids[root];
    // Capture mutable intrinsics before script can replace them. Materializing
    // the global also installs its ancestors. Native producers use EnsureBrand
    // in the receiving Context, independently of the public constructor name.
    let plan = &mut builder.plan;
    for row in &mut plan.interfaces {
        let members = &plan.members[row.first as usize..][..row.count as usize];
        row.deferred = u8::from(
            row.shape == 0
                && !members.iter().any(|m| {
                    m.kind == Install::ArrayIntrinsic as u32
                        || m.kind == Install::ObjectIntrinsic as u32
                }),
        );
    }
    plan.interfaces[plan.global as usize].deferred = 0;
    builder.plan.classes = ids
        .into_iter()
        .map(|(name, id)| (name.to_owned(), id))
        .collect();
    Ok(builder.plan)
}

struct Builder<'a> {
    package: &'a IdlPackage,
    plan: Plan,
    names: HashMap<String, u32>,
    capabilities: HashMap<(&'static str, &'static str, Action), Capability>,
}

impl Builder<'_> {
    fn offset(&mut self, name: &str) -> Result<u32> {
        if let Some(offset) = self.names.get(name) {
            return Ok(*offset);
        }
        ensure!(!name.as_bytes().contains(&0), "embedded NUL in IDL key");
        let offset = u32::try_from(self.plan.strings.len())?;
        self.plan.strings.extend_from_slice(name.as_bytes());
        self.plan.strings.push(0);
        self.names.insert(name.to_owned(), offset);
        Ok(offset)
    }

    fn interface(
        &mut self,
        definition: &Definition,
        linked: &LinkedSurface<'_>,
        parent: u32,
        global: Option<Descriptor<'_>>,
        prototype_only: bool,
    ) -> Result<()> {
        let mut item = Interface {
            name: self.offset(&definition.name)?,
            parent,
            first: self.plan.members.len().try_into()?,
            slot: ABSENT,
            call_slot: ABSENT,
            ..Default::default()
        };
        // V8 templates inherit prototype properties, but not legacy own
        // accessors installed on a base InstanceTemplate. Copy those rows
        // into each derived instance plan so wrapped subclasses expose the
        // same base instance surface as native browser objects.
        if parent != ABSENT {
            let base = &self.plan.interfaces[parent as usize];
            let (first, count) = (base.first as usize, base.count as usize);
            let inherited = self.plan.members[first..first + count]
                .iter()
                .filter(|member| member.site == Site::Instance as u32)
                .copied()
                .collect::<Vec<_>>();
            let start = self.plan.members.len();
            self.plan.members.extend(inherited);
            self.plan
                .inherited_instance_members
                .extend(start..self.plan.members.len());
        }
        item.error_prototype = match definition.object.intrinsic_parent.as_deref() {
            None => 0,
            Some("Error") if parent == ABSENT && definition.name == "DOMException" => 1,
            _ => bail!("unsupported intrinsic parent"),
        };
        if definition.name == "Storage" {
            for kind in ["indexed", "named"] {
                ensure!(
                    definition.handlers.iter().any(|h| h.kind == kind
                        && h.site == Site::Instance
                        && ["getter", "setter", "deleter"]
                            .iter()
                            .all(|op| h.operations.iter().any(|item| item == op))
                        && (kind != "named" || h.flags.iter().any(|flag| flag == "NonMasking"))),
                    "missing mutable property handler"
                );
            }
            item.named_non_masking = u8::from(!self.plan.dom_rules.hidden_collection_names);
            item.named = PropertyPolicy::storage(true, self.plan.dom_rules.hidden_collection_names);
            item.indexed = PropertyPolicy::storage(false, false);
        }
        if definition.name == "Window" {
            item.indexed = PropertyPolicy::collection(false, false);
        }
        if definition.name == "WindowProperties" {
            ensure!(
                prototype_only
                    && ["named", "indexed"].iter().all(|kind| {
                        definition.handlers.iter().any(|h| {
                            h.kind == *kind
                                && h.site == Site::Prototype
                                && h.operations.iter().any(|op| op == "getter")
                                && (h.kind != "named" || h.flags.iter().any(|f| f == "NonMasking"))
                        })
                    }),
                "missing named-properties prototype handlers"
            );
            item.named_non_masking = 1;
            item.named = PropertyPolicy::named_prototype();
            item.indexed = PropertyPolicy::named_prototype();
        }
        if definition.name == "DOMStringMap" {
            for kind in ["indexed", "named"] {
                ensure!(
                    definition
                        .handlers
                        .iter()
                        .any(|h| h.kind == kind && h.site == Site::Instance),
                    "missing dataset handler"
                );
            }
            item.named = PropertyPolicy::storage(true, false);
            item.indexed = PropertyPolicy::storage(false, false);
        }
        if matches!(
            definition.name.as_str(),
            "PluginArray"
                | "MimeTypeArray"
                | "Plugin"
                | "NodeList"
                | "RadioNodeList"
                | "HTMLCollection"
                | "HTMLAllCollection"
                | "HTMLFormControlsCollection"
                | "HTMLOptionsCollection"
                | "HTMLFormElement"
                | "HTMLSelectElement"
                | "DOMRectList"
                | "StyleSheetList"
                | "CSSRuleList"
                | "CSSStyleDeclaration"
                | "MediaList"
                | "DOMTokenList"
                | "NamedNodeMap"
                | "FileList"
        ) {
            let named = matches!(
                definition.name.as_str(),
                "PluginArray"
                    | "MimeTypeArray"
                    | "Plugin"
                    | "HTMLCollection"
                    | "HTMLAllCollection"
                    | "HTMLFormControlsCollection"
                    | "HTMLOptionsCollection"
                    | "HTMLFormElement"
                    | "CSSStyleDeclaration"
                    | "NamedNodeMap"
            );
            let has = |kind: &str| {
                definition
                    .handlers
                    .iter()
                    .any(|h| h.kind == kind && h.site == Site::Instance)
            };
            ensure!(
                has("indexed") && (!named || has("named")),
                "missing collection handlers"
            );
            item.indexed = PropertyPolicy::collection(false, false);
            if definition.name == "HTMLAllCollection" {
                ensure!(has("undetectable"), "missing undetectable instance handler");
                item.instance_flags |= access::UNDETECTABLE;
            }
            if definition.name == "CSSStyleDeclaration" {
                ensure!(
                    definition.handlers.iter().any(|h| h.kind == "named"
                        && h.site == Site::Instance
                        && h.operations.iter().any(|op| op == "setter")
                        && h.flags.iter().any(|flag| flag == "NonMasking")),
                    "missing writable named handler"
                );
                item.named = PropertyPolicy::named_text();
            } else if named
                && definition
                    .extended_attributes
                    .iter()
                    .any(|a| a == "LegacyOverrideBuiltIns")
            {
                item.named = PropertyPolicy::override_builtins();
            } else if named {
                if matches!(
                    definition.name.as_str(),
                    "NamedNodeMap" | "PluginArray" | "MimeTypeArray" | "Plugin"
                ) {
                    item.named_non_masking = 1;
                }
                item.named =
                    PropertyPolicy::collection(true, self.plan.dom_rules.hidden_collection_names);
            }
        }
        item.shape = if prototype_only {
            3
        } else {
            match definition.object.shape.as_str() {
                "constructor" => 0,
                "no_prototype" => 1,
                "namespace" => 2,
                "prototype_only" => 3,
                _ => bail!("invalid exposed interface shape"),
            }
        };
        if item.shape != 3 {
            let desc = global.context("missing global")?;
            item.flags = desc.flags.into();
            if item.shape == 2 {
                ensure!(
                    desc.shape == Shape::Data && parent == ABSENT,
                    "invalid namespace"
                );
            } else {
                let Shape::Function(length, _) = desc.shape else {
                    bail!("invalid constructor")
                };
                item.length = length;
                let prototype = linked.sites[Site::Interface as usize]
                    .iter()
                    .find(|row| row.key == "prototype");
                ensure!(
                    (item.shape == 1) == prototype.is_none(),
                    "inconsistent prototype"
                );
                if let Some(prototype) = prototype {
                    ensure!(
                        matches!(prototype.desc.flags, 6 | 7),
                        "invalid prototype flags"
                    );
                    item.prototype_flags = prototype.desc.flags.into();
                }
                let fallback = if definition.constructors.is_empty() {
                    ILLEGAL_CONSTRUCTOR
                } else {
                    PLACEHOLDER
                };
                item.slot = self.slot(definition, None, "", Action::Construct, fallback)?;
            }
        }
        for rows in &linked.sites {
            for row in rows {
                // Auto-generated constructor keys and non-IDL globals are V8's.
                let Some(property) = row.property else {
                    continue;
                };
                let member = self
                    .member(definition, property, row)
                    .with_context(|| format!("member {}", row.key))?;
                if definition.name == "HTMLAllCollection"
                    && row.key == "item"
                    && property.site == Site::Prototype
                {
                    ensure!(
                        property.install == Install::Method,
                        "invalid instance call target"
                    );
                    item.call_slot = member.slot;
                }
                self.plan.members.push(member);
            }
        }
        ensure!(
            item.instance_flags & access::UNDETECTABLE == 0 || item.call_slot != ABSENT,
            "missing instance call target"
        );
        item.count = u32::try_from(self.plan.members.len())? - item.first;
        self.link_access(definition, &mut item)?;
        self.plan.interfaces.push(item);
        Ok(())
    }
    fn member(&mut self, owner: &Definition, p: &Property, row: &Row<'_>) -> Result<Member> {
        let declaration = p.member.map(|i| &owner.members[i]);
        ensure!(
            row.desc.flags == p.flags,
            "property flags differ from definition"
        );
        let mut member = Member {
            name: self.offset(row.key)?,
            site: p.site as u32,
            kind: p.install as u32,
            flags: row.desc.flags.into(),
            slot: ABSENT,
            setter: ABSENT,
            unscopable: u32::from(p.unscopable),
            ..Default::default()
        };

        match p.install {
            Install::Accessor => {
                ensure!(
                    row.desc.shape == Shape::Accessor(true, p.setter == Some(true)),
                    "invalid accessor"
                );
                let target = match (owner.name.as_str(), p.site, row.key) {
                    ("Window", Site::Instance, "window" | "frames" | "self" | "top" | "parent")
                    | ("WorkerGlobalScope", Site::Prototype, "self") => GLOBAL_THIS,
                    _ => PLACEHOLDER,
                };
                member.slot = self.slot(owner, declaration, row.key, Action::Get, target)?;
                if p.setter == Some(true) {
                    member.setter =
                        self.slot(owner, declaration, row.key, Action::Set, PLACEHOLDER)?;
                }
            }
            Install::Method => {
                let Shape::Function(length, _) = row.desc.shape else {
                    bail!("expected operation")
                };
                ensure!(Some(length) == p.length, "method length mismatch");
                member.length = length;
                let action = if p.site == Site::Interface {
                    Action::Static
                } else {
                    Action::Method
                };
                member.slot = self.slot(owner, declaration, row.key, action, PLACEHOLDER)?;
            }
            Install::ArrayIntrinsic | Install::Alias | Install::ObjectIntrinsic => {
                let method = p
                    .alias_of
                    .as_deref()
                    .or(p.function_name.as_deref())
                    .unwrap_or(row.key);
                member.value = self.offset(method)?;
                member.length = p.length.unwrap_or_default();
            }
            Install::Constant => {
                ensure!(row.desc.shape == Shape::Data, "invalid constant");
                let value = declaration
                    .and_then(|m| m.value.as_deref())
                    .context("missing constant")?;
                let n = if let Some(hex) = value.strip_prefix("0x") {
                    i64::from_str_radix(hex, 16)?
                } else {
                    value.parse::<i64>()?
                };
                ensure!(
                    (i32::MIN as i64..=u32::MAX as i64).contains(&n),
                    "constant out of range"
                );
                member.value = n as u32;
                // All constants are numeric. Distinguish signed -1 and unsigned 0xffffffff.
                member.length = u32::from(n < 0);
            }
            Install::Constructor
            | Install::Unscopables
            | Install::ToStringTag
            | Install::Undefined => {}
        }
        // The IDL result contract is independent of native/placeholder/override dispatch.
        if member.slot != ABSENT {
            self.plan.slots[member.slot as usize].returns_promise = u8::from(p.promise);
        }
        Ok(member)
    }

    fn slot(
        &mut self,
        owner: &Definition,
        declaration: Option<&Declaration>,
        key: &str,
        action: Action,
        fallback: u32,
    ) -> Result<u32> {
        let (slot, call) = self.registration(owner, declaration, key, action, fallback)?;
        let index = u32::try_from(self.plan.slots.len())?;
        self.plan.slots.push(slot);
        self.plan.calls.push(call);
        Ok(index)
    }

    fn arguments(
        &mut self,
        owner: &Definition,
        declaration: Option<&Declaration>,
        cap: Capability,
    ) -> Result<u32> {
        let fields = cap.fields;
        if cap.action == Action::Construct {
            return self.positional(single(&owner.constructors)?, fields);
        }
        let member = declaration.context("native member lacks IDL declaration")?;
        ensure!(
            member.is_static == (cap.action == Action::Static),
            "wrong native member site"
        );
        match cap.action {
            Action::Get | Action::Set => {
                number(&member.result)?;
                let setter = cap.action == Action::Set;
                ensure!(
                    member.kind == "attribute" && fields.len() == usize::from(setter),
                    "invalid attribute signature"
                );
                if setter {
                    ensure!(
                        member.readonly == Some(false),
                        "write to read-only attribute"
                    );
                    self.argument(fields[0], 0, f64::NAN)?;
                }
                Ok(NATIVE)
            }
            Action::Method => {
                let signature = single(&member.overloads)?;
                let result = signature
                    .return_type
                    .as_ref()
                    .context("missing return type")?;
                ensure!(
                    result.kind == "named"
                        && matches!(
                            result.name.as_deref(),
                            Some("object" | "unrestricted double")
                        ),
                    "unsupported return type"
                );
                self.positional(signature, fields)
            }
            Action::Static => {
                let signature = single(&member.overloads)?;
                let [arg] = signature.arguments.as_slice() else {
                    bail!("expected one dictionary argument")
                };
                ensure!(
                    arg.optionality == Optionality::Optional
                        && arg.default.as_deref() == Some("{}")
                        && arg.ty.kind == "named"
                        && signature
                            .return_type
                            .as_ref()
                            .and_then(|v| v.name.as_deref())
                            == Some(&owner.name),
                    "unsupported factory signature"
                );
                let dict = self
                    .package
                    .dictionary(arg.ty.name.as_deref().context("missing dictionary name")?)
                    .context("missing dictionary")?;
                ensure!(
                    dict.parent.is_none() && dict.members.len() == fields.len(),
                    "incompatible dictionary"
                );
                let mut sorted = dict.members.iter().collect::<Vec<_>>();
                sorted.sort_unstable_by_key(|field| &field.name);
                let mut used = HashSet::new();
                for field in sorted {
                    number(&field.ty)?;
                    let index = fields
                        .iter()
                        .position(|&name| name == field.name)
                        .context("unknown dictionary field")?;
                    ensure!(
                        !field.required && used.insert(index),
                        "invalid dictionary field"
                    );
                    self.argument(
                        &field.name,
                        index,
                        field
                            .default
                            .as_deref()
                            .context("missing field default")?
                            .parse()?,
                    )?;
                }
                Ok(DICTIONARY)
            }
            Action::Construct => unreachable!(),
        }
    }

    fn positional(&mut self, signature: &Signature, fields: &[&str]) -> Result<u32> {
        ensure!(
            signature.arguments.len() == fields.len(),
            "incompatible argument count"
        );
        for (index, (arg, &name)) in signature.arguments.iter().zip(fields).enumerate() {
            number(&arg.ty)?;
            ensure!(
                arg.name == name && arg.optionality == Optionality::Optional,
                "incompatible positional argument {name}"
            );
            self.argument(
                name,
                index,
                arg.default
                    .as_deref()
                    .context("missing positional default")?
                    .parse()?,
            )?;
        }
        Ok(NATIVE)
    }

    fn argument(&mut self, key: &str, index: usize, default_value: f64) -> Result<()> {
        let name = self.offset(key)?;
        self.plan.args.push(Arg {
            name,
            index: index.try_into()?,
            default_value,
        });
        Ok(())
    }
}

fn single(signatures: &[Signature]) -> Result<&Signature> {
    let [signature] = signatures else {
        bail!("expected exactly one supported signature")
    };
    Ok(signature)
}

fn number(ty: &Type) -> Result<()> {
    ensure!(
        ty.kind == "named"
            && ty.name.as_deref() == Some("unrestricted double")
            && ty.annotations.is_empty(),
        "expected unrestricted double"
    );
    Ok(())
}

#[cfg(test)]
mod tests;
