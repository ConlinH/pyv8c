use super::{Config, Plan, defaults, identity};

// Bit 7 requests a key check before V8 inspects the property or captures a stack.
const CHECK_KEY: u8 = 1 << 7;

fn interface_enabled(config: &Config, interface: &str) -> bool {
    matches(&config.interfaces, interface)
        && !config
            .exclude_interfaces
            .iter()
            .any(|name| name == interface)
}

fn member_matches(patterns: &[String], interface: &str, member: &str) -> bool {
    patterns.iter().any(|pattern| {
        pattern
            .split_once('.')
            .is_some_and(|(owner, key)| glob(owner, interface) && glob(key, member))
    })
}

fn quiet(config: &Config, interface: &str, member: &str) -> bool {
    config.default_filter
        && defaults::noisy(member)
        && !member_matches(&config.keep_members, interface, member)
}

pub(super) fn property(config: &Config, plan: &Plan, property: &super::value::Property) -> bool {
    let Some(row) = plan.interfaces.get(property.brand as usize) else {
        return false;
    };
    let global_read = property.brand == plan.global && property.kind <= 2;
    if config.exclude_members.is_empty() && !global_read {
        return true;
    }
    let interface = plan.name(row.name);
    let selected = |key: &str| {
        !(member_matches(&config.exclude_members, interface, key)
            || (global_read && quiet(config, interface, key)))
    };
    // The synchronous bridge lends the key. Common global names need no allocation.
    let key = unsafe { std::slice::from_raw_parts(property.key, property.length) };
    let mut ascii = [0u8; 64];
    if key.len() <= ascii.len() && key.iter().all(|&c| c < 128) {
        for (dst, &src) in ascii.iter_mut().zip(key) {
            *dst = src as u8;
        }
        std::str::from_utf8(&ascii[..key.len()]).is_ok_and(selected)
    } else {
        config.exclude_members.is_empty() || selected(&String::from_utf16_lossy(key))
    }
}

// Index order matches TraceProperty::Kind in trace.h.
pub(super) const PROBES: [&str; 6] = ["has", "descriptor", "get", "set", "define", "delete"];

pub(super) fn properties(config: &Config, plan: &Plan) -> Vec<u8> {
    if config.mode != super::Mode::Deep || !matches(&config.routes, "property") {
        return Vec::new();
    }
    let mut mask = 0;
    for (bit, kind) in PROBES.iter().enumerate() {
        if matches(&config.events, kind) {
            mask |= 1 << bit;
        }
    }
    if mask == 0 {
        return Vec::new();
    }
    plan.interfaces
        .iter()
        .enumerate()
        .map(|(brand, row)| {
            let interface = plan.name(row.name);
            if !interface_enabled(config, interface) {
                return 0;
            }
            let custom = config.exclude_members.iter().any(|p| {
                p.split_once('.')
                    .is_some_and(|(owner, _)| glob(owner, interface))
            });
            if custom || (config.default_filter && brand == plan.global as usize) {
                mask | CHECK_KEY
            } else {
                mask
            }
        })
        .collect()
}

// Anchored, case-sensitive glob. '?' consumes a Unicode scalar, including
// a query delimiter. A '*' backtracks by one scalar without recursive calls.
fn glob(mut pattern: &str, mut input: &str) -> bool {
    let mut star = None;
    while let Some(c) = input.chars().next() {
        let next = pattern.chars().next();
        if next == Some('*') {
            pattern = &pattern[1..];
            star = Some((pattern, input));
        } else if next == Some('?') || next == Some(c) {
            pattern = &pattern[next.unwrap().len_utf8()..];
            input = &input[c.len_utf8()..];
        } else if let Some((suffix, start)) = star {
            pattern = suffix;
            input = &start[start.chars().next().unwrap().len_utf8()..];
            star = (!input.is_empty()).then_some((suffix, input));
        } else {
            return false;
        }
    }
    pattern.trim_matches('*').is_empty()
}

fn matches(items: &[String], name: &str) -> bool {
    items.is_empty() || items.iter().any(|s| s == name)
}

// Bits match TraceInput.target. A call without new fails before override lookup.
// Only filtered pages allocate this table. The shared IDL plan is immutable.
pub(super) fn slots(config: &Config, plan: &Plan) -> Vec<u8> {
    if !config.default_filter
        && config.exclude_interfaces.is_empty()
        && config.exclude_members.is_empty()
        && config.interfaces.is_empty()
        && config.events.is_empty()
        && config.routes.is_empty()
    {
        return Vec::new();
    }
    let alternatives = (u8::from(matches(&config.routes, "python_override")) << 1)
        | (u8::from(matches(&config.routes, "fixed_override")) << 2)
        | (u8::from(matches(&config.routes, "illegal_constructor")) << 3)
        | (u8::from(matches(&config.routes, "javascript_override")) << 4);
    (0..plan.slots.len())
        .map(|i| {
            let (interface, member, kind, route) = identity(plan, i, 0);
            if !interface_enabled(config, interface)
                || !matches(&config.events, kind)
                || member_matches(&config.exclude_members, interface, member)
            {
                return 0;
            }
            let targets = alternatives | u8::from(matches(&config.routes, route));
            if kind == "get"
                && plan.slots[i].owner == plan.global
                && quiet(config, interface, member)
                && !matches!(route, "unimplemented" | "unimplemented_promise")
            {
                // All selected targets of this quiet getter are exceptions only.
                targets | 0x80
            } else {
                targets
            }
        })
        .collect()
}

pub(super) fn script(patterns: &[String], source: &str) -> bool {
    patterns.is_empty() || (!source.is_empty() && patterns.iter().any(|p| glob(p, source)))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn script_urls() {
        assert!(glob("*/?.js?v=*", "https://local/猫.js?v=3"));
        assert!(glob("**/*x*y", "a/xxxy"));
        assert!(!glob("*/a.js", "https://local/a.js?v=1"));
        assert!(!glob("*/a.js", "https://local/A.js"));
        assert!(!script(&["*".into()], ""));
    }
}
