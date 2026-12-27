//! Resolve a member's parameters and Rust execution target together.
use super::*;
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
        let mut target = capability.map_or(crate::Target::General, crate::Target::Native);
        slot.kind = match capability {
            Some(cap) => self.arguments(owner, declaration, cap)?,
            None => {
                if let Some(effect) =
                    self.effect_parameters(&mut slot, &owner.name, name, action)?
                {
                    target = crate::Target::Effect(effect);
                    CALLBACK
                } else if let Some((executor, input)) = crate::api::link(&owner.name, name, action)
                {
                    target = crate::Target::Data(executor);
                    self.data_parameters(&mut slot, owner, declaration, action, input)?;
                    DATA
                } else if let Some(params) = pyv8c_web::css::signature(&owner.name, name, action) {
                    target = crate::Target::Style;
                    self.service_parameters(&mut slot, owner, declaration, action, params)?;
                    SERVICE
                } else if let Some((handler, params)) =
                    crate::api::dom::link(&owner.name, name, action)
                {
                    self.service_parameters(&mut slot, owner, declaration, action, params)?;
                    target = handler;
                    SERVICE
                } else {
                    fallback
                }
            }
        };
        if capability.is_some() {
            slot.first = first.try_into()?;
            slot.count = (self.plan.args.len() - first).try_into()?;
        }
        Ok((
            slot,
            crate::Call {
                action,
                target,
                is_static: action == Action::Static
                    || declaration.is_some_and(|item| item.is_static),
            },
        ))
    }
}
