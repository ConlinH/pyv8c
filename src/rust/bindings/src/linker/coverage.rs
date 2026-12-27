//! Offline only. Derive a stable semantic identity from the final installation
//! record, not from slot numbers, source spelling or strings in the adapter.
use super::*;
use serde_json::{Value, json};
use std::{collections::BTreeMap, ffi::CStr};

/// Counts callable actions separately from non-callable reflection records.
pub fn coverage(package: &IdlPackage) -> Result<Value> {
    report(package, Realm::Window, None)
}

/// Look up an exposed member using the real linked plan, without creating a V8 context.
pub fn find(package: &IdlPackage, query: &str) -> Result<Value> {
    let (realm, query) = match query.split_once(':') {
        None => (Realm::Window, query),
        Some(("Window", name)) => (Realm::Window, name),
        Some(("DedicatedWorker", name)) => (Realm::DedicatedWorker, name),
        Some((realm, _)) => bail!("unknown Realm {realm}"),
    };
    let (owner, key) = query
        .split_once('.')
        .context("expected [Realm:]Interface.member")?;
    ensure!(
        !owner.is_empty() && !key.is_empty(),
        "expected [Realm:]Interface.member"
    );
    report(package, realm, Some((owner, key)))
}

fn report(package: &IdlPackage, realm: Realm, query: Option<(&str, &str)>) -> Result<Value> {
    let plan = link(package, realm)?;
    let name = |offset: u32| {
        CStr::from_bytes_until_nul(&plan.strings[offset as usize..])
            .unwrap()
            .to_str()
            .unwrap()
    };
    let mut counts = BTreeMap::new();
    let mut actions = BTreeMap::new();
    let mut slots = HashSet::new();
    for (i, class) in plan.interfaces.iter().enumerate() {
        let owner = name(class.name);
        let mut add = |site: &str,
                       key: &str,
                       action: &str,
                       id: u32,
                       kind: &'static str,
                       alias: Option<&str>|
         -> Result<()> {
            let semantic = format!("{}:{owner}:{site}:{key}:{action}", realm.name());
            let category = if id == ABSENT {
                kind
            } else {
                let slot = &plan.slots[id as usize];
                ensure!(
                    slots.insert(id) && slot.owner as usize == i && name(slot.member) == key,
                    "invalid slot for {semantic}"
                );
                route(slot, owner, key)?
            };
            if query.is_some_and(|requested| requested != (owner, key)) {
                return Ok(());
            }
            *counts.entry(category).or_insert(0usize) += 1;
            let mut item = json!({"interface":owner,"site":site,"member":key,"action":action,"capability":category});
            if query.is_some()
                && id != ABSENT
                && let Some(entry) = implementation(plan.calls[id as usize].target)
            {
                item["implementation"] = entry;
            }
            if let Some(target) = alias {
                item["target"] = json!(target);
            }
            ensure!(
                actions.insert(semantic, item).is_none(),
                "duplicate semantic key"
            );
            Ok(())
        };
        if class.slot != ABSENT {
            add(
                "interface",
                "constructor",
                "construct",
                class.slot,
                "",
                None,
            )?;
        }
        for (offset, entry) in plan.members
            [class.first as usize..(class.first + class.count) as usize]
            .iter()
            .enumerate()
        {
            if plan
                .inherited_instance_members
                .contains(&(class.first as usize + offset))
            {
                continue;
            }
            let site = match entry.site {
                s if s == Site::Interface as u32 => "interface",
                s if s == Site::Prototype as u32 => "prototype",
                s if s == Site::Instance as u32 => "instance",
                _ => bail!("invalid member site"),
            };
            let key = name(entry.name);
            let kind = entry.kind;
            if kind == Install::Accessor as u32 {
                add(site, key, "get", entry.slot, "", None)?;
                if entry.setter != ABSENT {
                    add(site, key, "set", entry.setter, "", None)?;
                }
            } else if kind == Install::Method as u32 {
                add(site, key, "call", entry.slot, "", None)?;
            } else if kind == Install::ArrayIntrinsic as u32
                || kind == Install::ObjectIntrinsic as u32
            {
                add(
                    site,
                    key,
                    "call",
                    ABSENT,
                    "v8_builtin",
                    Some(name(entry.value)),
                )?;
            } else if kind == Install::Alias as u32 {
                add(site, key, "alias", ABSENT, "alias", Some(name(entry.value)))?;
            } else {
                let action = match kind {
                    k if k == Install::Constant as u32 => "constant",
                    k if k == Install::Constructor as u32 => "constructor_reference",
                    k if k == Install::ToStringTag as u32 => "to_string_tag",
                    k if k == Install::Unscopables as u32 => "unscopables",
                    k if k == Install::Undefined as u32 => "undefined",
                    _ => bail!("invalid installation kind"),
                };
                add(site, key, action, ABSENT, "reflection", None)?;
            }
        }
    }
    ensure!(slots.len() == plan.slots.len(), "orphaned slots");
    if let Some((owner, key)) = query {
        ensure!(
            !actions.is_empty(),
            "{owner}.{key} not declared on this interface in {}",
            realm.name()
        );
        return Ok(
            json!({"chromium_version":package.chromium_version(),"realm":realm.name(),"actions":actions}),
        );
    }
    Ok(
        json!({"format":"pyv8c-binding-coverage", "schema_version":1,
        "chromium_version":package.chromium_version(),"realm":"Window",
        "interfaces":plan.interfaces.len(),"installed_members":plan.members.len(),
        "slots":plan.slots.len(),"counts":counts,"actions":actions}),
    )
}

// Resolve only the selected executor. No member-name index or paths in the runtime plan.
fn implementation(target: crate::Target) -> Option<Value> {
    use crate::{
        Target,
        api::{dom::Handler, events::Effect},
    };
    let module = match target {
        Target::General => return None,
        Target::Native(_) => {
            return Some(
                json!({"bindings":"src/rust/bindings/src/bridge/dispatch.rs","web":"src/rust/web/src/lib.rs"}),
            );
        }
        Target::Data(domain) => domain.module(),
        Target::Environment => "window::environment",
        Target::Style => "style",
        Target::Dom(handler) => match handler {
            Handler::Node => "dom::node",
            Handler::Document => "dom::document",
            Handler::Element => "dom::element",
            Handler::Forms => "html::forms",
            Handler::Worker => "messaging::worker",
            Handler::Window => "window",
            Handler::Location => "window::location",
            Handler::Frames => "window::frames",
            Handler::Svg => "svg",
            Handler::Performance => "performance",
            Handler::Canvas => "canvas::context",
            Handler::Observer => "dom::mutation_observer",
            Handler::CustomElements => "dom::custom_elements",
            Handler::Exception => "dom",
        },
        Target::Effect(effect) => match effect {
            Effect::Abort => "pyv8c_web::runtime::events::abort",
            Effect::Click => "html::activation",
            Effect::Handler | Effect::Listener => "pyv8c_web::runtime::events::target",
            Effect::Registry | Effect::Super => "dom::custom_elements",
            Effect::Focus => "html::focus",
            Effect::Event => "pyv8c_web::runtime::events::event",
            Effect::Timer => "timers",
            Effect::Forms => "html::forms",
            Effect::Observer => "dom::mutation_observer",
        },
    };
    let mut path = module.replace(' ', "").replace("::", "/");
    if matches!(module, "window" | "dom" | "fetch" | "dom::custom_elements") {
        path.push_str("/mod");
    }
    let mut result = json!({"bindings":format!("src/rust/bindings/src/api/{path}.rs")});
    let web = match target {
        Target::Dom(Handler::Node) => Some("tree"),
        Target::Dom(Handler::Exception) => Some("exception"),
        Target::Environment => Some("environment"),
        Target::Style => Some("tree/style"),
        _ => None,
    };
    if let Some(web) = web {
        result["web"] = json!(format!("src/rust/web/src/{web}.rs"));
    }
    Some(result)
}
