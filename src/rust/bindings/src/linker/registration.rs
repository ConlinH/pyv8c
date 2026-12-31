//! Resolve a member's parameters and Rust execution target together.
use super::*;
use crate::{
    Target,
    api::{Domain, events::Effect},
    bridge::arguments::Inputs,
};
use pyv8c_web::protocol::service::Param;

/// A link has one owner. Never retry another handler after conversion or execution.
pub(crate) fn unique<T>(
    owner: &str,
    key: &str,
    action: Action,
    candidates: impl IntoIterator<Item = (&'static str, Option<T>)>,
) -> Result<Option<T>> {
    let mut selected = None;
    for (source, candidate) in candidates {
        if let Some(value) = candidate {
            if let Some((first, _)) = selected {
                bail!(
                    "duplicate registration for {owner}.{key} {action:?} in {first} and {source}"
                );
            }
            selected = Some((source, value));
        }
    }
    Ok(selected.map(|(_, value)| value))
}

enum Registration {
    Native(Capability),
    Effect(Effect),
    Data(Domain, Inputs),
    Service(Target, &'static [Param]),
    Script(u32),
}

impl Builder<'_> {
    pub(super) fn registration(
        &mut self,
        owner: &Definition,
        declaration: Option<&Declaration>,
        key: &str,
        action: Action,
        fallback: u32,
    ) -> Result<(Slot, crate::Call)> {
        let capability = self
            .capabilities
            .get(&(owner.name.as_str(), key, action))
            .copied();
        let name = if action == Action::Construct {
            "constructor"
        } else {
            key
        };
        let member = self.offset(name)?;
        let first = self.plan.args.len();
        let mut slot = Slot {
            owner: self.plan.interfaces.len().try_into()?,
            member,
            ..Default::default()
        };
        let data = crate::api::link(&owner.name, name, action)?;
        let dom = crate::api::dom::link(&owner.name, name, action)?;
        let style = pyv8c_web::css::signature(&owner.name, name, action);
        let effect = self.effect_parameters(&mut slot, &owner.name, name, action)?;
        let script = crate::api::streams::signature(&owner.name, name, action)
            .or_else(|| crate::api::dom::traversal::signature(&owner.name, name, action));
        let found = unique(
            &owner.name,
            name,
            action,
            [
                ("native", capability.map(Registration::Native)),
                ("effect", effect.map(Registration::Effect)),
                ("script", script.map(Registration::Script)),
                (
                    "data",
                    data.map(|(handler, params)| Registration::Data(handler, params)),
                ),
                (
                    "style",
                    style.map(|params| Registration::Service(Target::Style, params)),
                ),
                (
                    "dom",
                    dom.map(|(handler, params)| Registration::Service(handler, params)),
                ),
            ],
        )?;
        let (kind, target) = match found {
            Some(Registration::Native(cap)) => {
                let kind = self.arguments(owner, declaration, cap)?;
                slot.first = first.try_into()?;
                slot.count = (self.plan.args.len() - first).try_into()?;
                (kind, Target::Native(cap))
            }
            Some(Registration::Effect(effect)) => (CALLBACK, Target::Effect(effect)),
            Some(Registration::Data(handler, params)) => {
                self.data_parameters(&mut slot, owner, declaration, action, params)?;
                (DATA, Target::Data(handler))
            }
            Some(Registration::Script(required)) => {
                slot.required = required;
                (SCRIPT, Target::Script)
            }
            Some(Registration::Service(handler, params)) => {
                self.service_parameters(&mut slot, owner, declaration, action, params)?;
                (SERVICE, handler)
            }
            None => (fallback, Target::General),
        };
        slot.kind = kind;
        // A class may only produce the interface declared by this slot. Reject
        // ambiguous overloads instead of inferring a brand from Python input.
        fn result_name(mut ty: &Type) -> Option<&str> {
            while matches!(ty.kind.as_str(), "promise" | "nullable") {
                ty = ty.inner.as_deref()?;
            }
            ty.name.as_deref().filter(|_| ty.kind == "named")
        }
        let result_name = declaration
            .and_then(|m| match action {
                Action::Get => result_name(&m.result),
                Action::Method | Action::Static => {
                    let mut results = m
                        .overloads
                        .iter()
                        .map(|o| o.return_type.as_ref().and_then(result_name));
                    let first = results.next()??;
                    results.all(|v| v == Some(first)).then_some(first)
                }
                _ => None,
            })
            .map(|name| self.offset(name))
            .transpose()?;
        Ok((
            slot,
            crate::Call {
                action,
                target,
                result_name,
                same_object: action == Action::Get
                    && declaration.is_some_and(|item| {
                        item.extended_attributes
                            .iter()
                            .any(|attr| attr == "SameObject")
                    }),
                is_static: action == Action::Static
                    || declaration.is_some_and(|item| item.is_static),
            },
        ))
    }
}

#[test]
fn duplicate_members_are_not_resolved_by_module_order() {
    let error = unique(
        "Element",
        "id",
        Action::Get,
        [("a", Some(1)), ("b", Some(2))],
    )
    .unwrap_err();
    assert!(error.to_string().contains("Element.id Get in a and b"));
}
