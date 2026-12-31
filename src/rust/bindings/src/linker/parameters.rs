//! Link only verified input shapes. A package cannot choose a native call
//! target, change its arity or turn a string argument into an object handle.
use super::{Action, Builder, Declaration, Definition, Optionality, Signature, Slot, Type};
use anyhow::{Context, Result, ensure};
use pyv8c_web::protocol::service::Param;

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub(crate) enum Conversion {
    Text,
    Boolean,
    Node,
    NodeOrText,
    Index,
    NullToEmpty,
    Number,
    Sequence,
    Record,
    Dictionary,
    Union,
    Enumeration,
    ArrayBuffer,
    View,
    Native,
    WriteBack,
    Callable,
    Serialize,
    Object,
    AnyNull,
    Json,
    ByteString,
    ArrayIndexOrText,
    Overloads,
    Overload,
    Promise,
}

#[repr(C)]
pub(crate) struct Parameter {
    pub kind: Conversion,
    pub(super) flags: u32,
    pub(super) name: u32,
    pub(super) reserved_field: u32,
}
const _: () = assert!(size_of::<Parameter>() == 16);
pub(super) const OPTIONAL: u32 = 1;
pub(super) const NULLABLE: u32 = 2;
pub(super) const VARIADIC: u32 = 4;
const SKIP_NULL: u32 = 8;
pub(super) const PERMISSIVE: u32 = 1024;
impl Parameter {
    pub fn required_interface(&self) -> Option<u32> {
        (self.reserved_field != super::ABSENT).then_some(self.reserved_field)
    }
    pub(crate) fn ignores_invalid_enum(&self) -> bool {
        self.kind == Conversion::Enumeration && self.flags & PERMISSIVE != 0
    }
    pub fn optional(&self) -> bool {
        self.flags & OPTIONAL != 0
    }
    pub fn nullable(&self) -> bool {
        self.flags & NULLABLE != 0
    }
    pub fn variadic(&self) -> bool {
        self.flags & VARIADIC != 0
    }
}

pub(super) fn named(ty: &Type, name: &str) -> bool {
    ty.kind == "named" && ty.name.as_deref() == Some(name) && ty.annotations.is_empty()
}

fn union(ty: &Type, names: &[&str]) -> bool {
    ty.kind == "union"
        && ty.members.len() == names.len()
        && ty
            .members
            .iter()
            .zip(names)
            .all(|(item, name)| named(item, name))
}

fn matches_type(param: Param, ty: &Type) -> bool {
    if ty.kind == "typedef" && ty.annotations.is_empty() {
        return ty
            .inner
            .as_deref()
            .is_some_and(|inner| matches_type(param, inner));
    }
    use Param::*;
    let html_union = |ty: &Type, null_to_empty: bool| {
        if ty.kind != "union" || ty.members.len() != 2 || !ty.annotations.is_empty() {
            return false;
        }
        let is_trusted = |t: &Type| named(t, "TrustedHTML");
        let is_dom = |t: &Type| {
            if null_to_empty {
                t.kind == "named"
                    && t.name.as_deref() == Some("DOMString")
                    && t.annotations == ["LegacyNullToEmptyString"]
            } else {
                named(t, "DOMString")
            }
        };
        (is_trusted(&ty.members[0]) && is_dom(&ty.members[1]))
            || (is_dom(&ty.members[0]) && is_trusted(&ty.members[1]))
    };
    if matches!(param, NullToEmpty | OptionalNullToEmpty) {
        return ty.kind == "named"
            && ty.name.as_deref() == Some("DOMString")
            && ty.annotations == ["LegacyNullToEmptyString"];
    }
    if param == HtmlNullToEmpty {
        return html_union(ty, true);
    }
    if param == ScriptNullToEmpty {
        if ty.kind != "union" || ty.members.len() != 2 || !ty.annotations.is_empty() {
            return false;
        }
        let is_trusted = |t: &Type| named(t, "TrustedScript");
        let is_dom = |t: &Type| {
            t.kind == "named"
                && t.name.as_deref() == Some("DOMString")
                && t.annotations == ["LegacyNullToEmptyString"]
        };
        return (is_trusted(&ty.members[0]) && is_dom(&ty.members[1]))
            || (is_dom(&ty.members[0]) && is_trusted(&ty.members[1]));
    }
    if !ty.annotations.is_empty() {
        return false;
    }
    let nested = ty.inner.as_deref();
    match param {
        NullToEmpty | OptionalNullToEmpty | HtmlNullToEmpty | ScriptNullToEmpty => unreachable!(),
        Index | OptionalIndex => named(ty, "unsigned long") || named(ty, "optional unsigned long"),
        OptionalIndexOrName => named(ty, "any"),
        Long | OptionalLong => named(ty, "long"),
        CanvasOptions => named(ty, "CanvasContextCreationAttributesModule"),
        CreationOptions => union(ty, &["DOMString", "ElementCreationOptions"]),
        ImportOptions => named(ty, "boolean") || union(ty, &["boolean", "ImportNodeOptions"]),
        String | OptionalString(_) | OptionalText => named(ty, "DOMString"),
        Enum(name) => named(ty, name),
        UsvString => named(ty, "USVString"),
        ScriptUrl => union(ty, &["TrustedScriptURL", "USVString"]),
        ScriptText => union(ty, &["TrustedScript", "DOMString"]),
        HtmlText => html_union(ty, false),
        OptionalNullableString => {
            ty.kind == "nullable" && nested.is_some_and(|inner| named(inner, "DOMString"))
        }
        NullableString => {
            ty.kind == "nullable"
                && nested.is_some_and(|inner| {
                    named(inner, "DOMString") || union(inner, &["DOMString", "TrustedScript"])
                })
        }
        Boolean | OptionalBool | DefaultFalse => named(ty, "boolean"),
        Node => named(ty, "Node"),
        Element => named(ty, "Element"),
        Attr => named(ty, "Attr"),
        NullableNode => ty.kind == "nullable" && nested.is_some_and(|t| named(t, "Node")),
        BoolOptions { dictionary, .. } => named(ty, dictionary),
        NodesOrStrings => {
            ty.kind == "variadic"
                && nested.is_some_and(|inner| {
                    union(inner, &["Node", "DOMString"])
                        || union(inner, &["Node", "DOMString", "TrustedScript"])
                })
        }
        Strings => ty.kind == "variadic" && nested.is_some_and(|inner| named(inner, "DOMString")),
    }
}

fn compatible(signature: &Signature, params: &[Param]) -> bool {
    signature.arguments.len() == params.len()
        && signature.arguments.iter().zip(params).all(|(arg, &param)| {
            let optionality = match param {
                Param::OptionalBool
                | Param::CanvasOptions
                | Param::OptionalIndex
                | Param::OptionalIndexOrName
                | Param::OptionalNullableString
                | Param::OptionalNullToEmpty
                | Param::OptionalText
                | Param::DefaultFalse
                | Param::ImportOptions
                | Param::OptionalString(_)
                | Param::BoolOptions { .. } => Optionality::Optional,
                Param::NodesOrStrings | Param::Strings => Optionality::Variadic,
                _ => Optionality::Required,
            };
            arg.optionality == optionality && matches_type(param, &arg.ty)
        })
}

impl Builder<'_> {
    pub(super) fn service_parameters(
        &mut self,
        slot: &mut Slot,
        owner: &Definition,
        member: Option<&Declaration>,
        action: Action,
        params: &[Param],
    ) -> Result<()> {
        slot.first = self.plan.parameters.len().try_into()?;
        slot.count = params.len().try_into()?;
        if action == Action::Get {
            ensure!(
                params.is_empty() && member.is_some_and(|m| !m.is_static && m.kind == "attribute"),
                "incompatible getter"
            );
            if owner.name == "Window" {
                slot.cache = match self.plan.name(slot.member) {
                    "navigator" | "clientInformation" => 1,
                    "screen" => 2,
                    "performance" => 3,
                    "customElements" => 4,
                    _ => 0,
                };
            } else if owner.name == "WorkerGlobalScope" {
                slot.cache = match self.plan.name(slot.member) {
                    "location" => 1,
                    "navigator" => 2,
                    "performance" => 3,
                    _ => 0,
                };
            } else if crate::api::window::environment::supports(
                &owner.name,
                self.plan.name(slot.member),
            ) {
                // Immutable per receiver. Window dimensions above may instead
                // reflect a child frame's live geometry and must remain dynamic.
                slot.cache = super::ABSENT;
            }
            return Ok(());
        }
        // A generated stringifier is installed as an ordinary method but has
        // no named IDL declaration. Its adapter signature is trusted and empty.
        if action == Action::Method && member.is_none() && params.is_empty() {
            slot.required = 0;
            return Ok(());
        }
        let overloads = if action == Action::Construct {
            &owner.constructors
        } else {
            let item = member.context("missing service declaration")?;
            ensure!(!item.is_static, "unexpected static service");
            if action == Action::Set {
                // PutForwards writes the referenced attribute, not the
                // readonly object. Only accept the trusted forwarding pair.
                let forwarded = item.readonly == Some(true)
                    && match item.name.as_str() {
                        "style" => {
                            named(&item.result, "CSSStyleDeclaration")
                                && item
                                    .extended_attributes
                                    .iter()
                                    .any(|a| a == "PutForwards=cssText")
                                && params == [Param::String]
                        }
                        "classList" => {
                            named(&item.result, "DOMTokenList")
                                && item
                                    .extended_attributes
                                    .iter()
                                    .any(|a| a == "PutForwards=value")
                                && params == [Param::String]
                        }
                        "media" => {
                            named(&item.result, "MediaList")
                                && item
                                    .extended_attributes
                                    .iter()
                                    .any(|a| a == "PutForwards=mediaText")
                                && params == [Param::NullToEmpty]
                        }
                        "location" => {
                            let ty = &item.result;
                            let location = match owner.name.as_str() {
                                "Window" => named(ty, "Location"),
                                name if crate::api::dom::document_location(name, &item.name) => {
                                    slot.access = super::access::Access::SameOrigin;
                                    ty.kind == "nullable"
                                        && ty.inner.as_deref().is_some_and(|t| named(t, "Location"))
                                }
                                _ => false,
                            };
                            location
                                && item
                                    .extended_attributes
                                    .iter()
                                    .any(|a| a == "PutForwards=href")
                                && params == [Param::UsvString]
                        }
                        _ => false,
                    };
                ensure!(
                    forwarded
                        || (item.readonly == Some(false)
                            && params.len() == 1
                            && matches_type(params[0], &item.result)),
                    "incompatible setter"
                );
                // A missing setter value is converted as JS undefined.
                let value = self.parameter(params[0])?;
                self.plan.parameters.push(value);
                return Ok(());
            }
            &item.overloads
        };
        // Chromium spells createElement's optional union as two overloads.
        let creation = params.last() == Some(&Param::CreationOptions);
        if creation {
            ensure!(
                overloads
                    .iter()
                    .any(|s| compatible(s, &params[..params.len() - 1])),
                "missing short creation overload"
            );
        }
        let optional_long =
            params == [Param::OptionalLong] && overloads.iter().any(|s| s.arguments.is_empty());
        let match_params: &[Param] = if optional_long {
            &[Param::Long]
        } else {
            params
        };
        let mut candidates = overloads.iter().filter(|s| compatible(s, match_params));
        let signature = candidates
            .next()
            .context("missing compatible service signature")?;
        ensure!(candidates.next().is_none(), "ambiguous service signature");
        slot.required =
            (signature.required_arguments - usize::from(creation || optional_long)).try_into()?;
        if action == Action::Construct
            && matches!(owner.name.as_str(), "DocumentFragment" | "Text" | "Comment")
        {
            slot.cache = 3; // constructor requires the current document
        }
        // Build dictionary and union children first, then append one contiguous
        // run of top-level parameters. Slot.count excludes all child nodes.
        let mut arguments = Vec::with_capacity(params.len());
        for (i, &param) in params.iter().enumerate() {
            let default = signature.arguments[i].default.as_deref();
            let valid = match param {
                Param::DefaultFalse | Param::ImportOptions => default == Some("false"),
                Param::OptionalIndex => matches!(default, None | Some("0")),
                Param::OptionalNullToEmpty => default == Some("\"\""),
                Param::OptionalNullableString => matches!(default, None | Some("null")),
                Param::BoolOptions { .. } | Param::CanvasOptions => default == Some("{}"),
                Param::OptionalString(value) => {
                    default
                        .and_then(|s| serde_json::from_str::<String>(s).ok())
                        .as_deref()
                        == Some(value)
                }
                _ => default.is_none(),
            };
            ensure!(valid, "incompatible service default");
            let param =
                if param == Param::ImportOptions && named(&signature.arguments[i].ty, "boolean") {
                    Param::DefaultFalse
                } else {
                    param
                };
            arguments.push(self.parameter(param)?);
        }
        slot.first = self.plan.parameters.len().try_into()?;
        self.plan.parameters.extend(arguments);
        Ok(())
    }

    fn parameter(&mut self, param: Param) -> Result<Parameter> {
        use Conversion::*;
        let (kind, flags) = match param {
            Param::String
            | Param::Enum(_)
            | Param::UsvString
            | Param::ScriptUrl
            | Param::ScriptText
            | Param::HtmlText => (Text, 0),
            Param::Index | Param::Long => (Index, 0),
            Param::OptionalIndex | Param::OptionalLong => (Index, OPTIONAL),
            Param::OptionalIndexOrName => (ArrayIndexOrText, OPTIONAL),
            Param::Boolean => (Boolean, 0),
            Param::NullToEmpty | Param::HtmlNullToEmpty | Param::ScriptNullToEmpty => {
                (NullToEmpty, 0)
            }
            Param::OptionalNullToEmpty => (NullToEmpty, OPTIONAL),
            Param::DefaultFalse | Param::OptionalBool => (Boolean, OPTIONAL),
            Param::OptionalText | Param::OptionalString(_) => (Text, OPTIONAL),
            Param::NullableString => (Text, NULLABLE),
            Param::OptionalNullableString => (Text, OPTIONAL | NULLABLE),
            Param::Node => (Node, 0),
            Param::Element => {
                return Ok(Parameter {
                    reserved_field: self.offset("Element")?,
                    ..Parameter::leaf(Node)
                });
            }
            Param::Attr => {
                return Ok(Parameter {
                    reserved_field: self.offset("Attr")?,
                    ..Parameter::leaf(Node)
                });
            }
            Param::NullableNode => (Node, NULLABLE),
            Param::NodesOrStrings => (NodeOrText, VARIADIC),
            Param::Strings => (Text, VARIADIC),
            Param::CanvasOptions => {
                use crate::bridge::arguments::Input;
                let mut fields = self.dictionary_fields(
                    "CanvasContextCreationAttributesModule",
                    &[("alpha", Input::Optional(&Input::Boolean, Some("true")))],
                    true,
                )?;
                fields[0].flags |= super::data::MISSING;
                let mut options = self.composite(Dictionary, fields)?;
                options.flags |= OPTIONAL | PERMISSIVE;
                return Ok(options);
            }
            Param::CreationOptions => {
                return self.options("ElementCreationOptions", "is", Some(Text));
            }
            Param::ImportOptions => {
                return self.options("ImportNodeOptions", "selfOnly", Some(Boolean));
            }
            Param::BoolOptions { dictionary, field } => {
                return self.options(dictionary, field, None);
            }
        };
        Ok(Parameter {
            flags,
            ..Parameter::leaf(kind)
        })
    }

    // These DOM calls consume one scalar field. Validate the entire dictionary,
    // including optional interface fields whose getters can run script first.
    fn options(
        &mut self,
        dictionary: &str,
        field: &str,
        scalar: Option<Conversion>,
    ) -> Result<Parameter> {
        use Conversion::*;
        let dict = self
            .package
            .dictionary(dictionary)
            .context("missing DOM options")?;
        ensure!(dict.parent.is_none(), "unexpected DOM dictionary parent");
        let registry = "customElementRegistry";
        let mut fields = Vec::new();
        if let Some(member) = dict.members.iter().find(|m| m.name == registry) {
            let nullable = member.ty.kind == "nullable";
            let ty = if nullable {
                member
                    .ty
                    .inner
                    .as_deref()
                    .context("missing nullable type")?
            } else {
                &member.ty
            };
            ensure!(
                scalar.is_some()
                    && !member.required
                    && member.default.is_none()
                    && named(ty, "CustomElementRegistry")
                    && (member.extended_attributes.is_empty()
                        || member.extended_attributes
                            == ["RuntimeEnabled=ScopedCustomElementRegistry"]),
                "incompatible registry option"
            );
            // Gated in 145. A disabled field must not even trigger a getter.
            if member.extended_attributes.is_empty() {
                fields.push(Parameter {
                    kind: Native,
                    flags: OPTIONAL | if nullable { NULLABLE } else { 0 },
                    name: self.offset(registry)?,
                    reserved_field: self.offset("CustomElementRegistry")?,
                });
            }
        }
        let member = dict
            .members
            .iter()
            .find(|m| m.name == field)
            .context("missing DOM field")?;
        let kind = scalar.unwrap_or(Boolean);
        let (expected, default, flags) = if kind == Text {
            // A null legacy 'is' option does not request a customized built-in.
            ("DOMString", None, OPTIONAL | SKIP_NULL)
        } else {
            ("boolean", Some("false"), OPTIONAL)
        };
        ensure!(
            dict.members
                .iter()
                .all(|m| m.name == field || m.name == registry)
                && !member.required
                && member.extended_attributes.is_empty()
                && member.default.as_deref() == default
                && named(&member.ty, expected),
            "incompatible DOM option"
        );
        fields.push(Parameter {
            name: self.offset(field)?,
            flags,
            ..Parameter::leaf(kind)
        });
        let options = self.composite(Dictionary, fields)?;
        if let Some(kind) = scalar {
            let mut either = self.composite(Union, vec![Parameter::leaf(kind), options])?;
            either.flags |= OPTIONAL;
            Ok(either)
        } else {
            Ok(options)
        }
    }
}

#[cfg(test)]
pub(super) fn check_dom_signatures(package: &pyv8c_idl::IdlPackage) -> Result<()> {
    use Param::*;
    let definitions = package.definitions()?;
    let accepts = |owner: &str, key: &str, params: &[Param]| {
        definitions[owner]
            .members
            .iter()
            .find(|m| m.name == key)
            .unwrap()
            .overloads
            .iter()
            .filter(|s| compatible(s, params))
            .count()
            == 1
    };
    assert!(accepts(
        "Element",
        "setAttributeNS",
        &[NullableString, String, String]
    ));
    assert!(accepts("Element", "append", &[NodesOrStrings]));
    assert!(accepts("Node", "insertBefore", &[Node, NullableNode]));
    assert!(!accepts("Node", "insertBefore", &[Node, Node]));
    assert!(!accepts("Element", "append", &[String]));
    Ok(())
}
