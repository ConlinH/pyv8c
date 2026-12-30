/// Indexed and named hooks share the operation order of TraceProperty::Kind.
/// The immutable row fully specifies shadowing, out-of-range interception,
/// property attributes and the result of rejected writes. Zero falls through.
#[repr(transparent)]
#[derive(Default, PartialEq)]
pub(crate) struct PropertyPolicy([u8; 6]);

impl PropertyPolicy {
    const CHECK_OWN: u8 = 8;
    const CHECK_PROTOTYPE: u8 = 16;
    const SILENT_SUCCESS: u8 = 128;

    // LegacyOverrideBuiltIns reads through the named getter even for "in".
    // Only assignment defers to a prototype setter. Delete is ordinary.
    pub(super) fn override_builtins() -> Self {
        const READ_ONLY: u8 = 1;
        const DONT_ENUM: u8 = 2;
        const THROW_STRICT: u8 = 64;
        let read = READ_ONLY | DONT_ENUM;
        let reject = read | THROW_STRICT | Self::SILENT_SUCCESS;
        Self([0, read, read, reject | Self::CHECK_PROTOTYPE, reject, 0])
    }

    // The named-properties prototype exposes writable, non-enumerable
    // descriptors. Assignment on the global creates an ordinary own property.
    pub(super) fn named_prototype() -> Self {
        const DONT_ENUM: u8 = 2;
        const REJECT: u8 = 1 | 32 | 64; // read-only operation on every key, throw in strict mode
        let visible = DONT_ENUM | Self::CHECK_PROTOTYPE;
        let ignore = REJECT | Self::SILENT_SUCCESS;
        Self([visible, visible, visible, ignore, ignore, REJECT])
    }

    // Non-masking writable named properties. A descriptor can be writable
    // even when a particular backing object must reject mutation at runtime.
    pub(super) fn named_text() -> Self {
        let visible = Self::CHECK_OWN | Self::CHECK_PROTOTYPE;
        let accept = visible | Self::SILENT_SUCCESS;
        Self([visible, visible, visible, accept, accept, accept])
    }

    // A writable property bag accepts new keys as well as existing names.
    // Keys on the prototype remain hidden on reads and ordinary writes.
    pub(super) fn storage(named: bool, hidden_names: bool) -> Self {
        const ALL_KEYS: u8 = 32;
        let visible = Self::CHECK_OWN | if named { Self::CHECK_PROTOTYPE } else { 0 };
        let supported = if hidden_names {
            Self::CHECK_OWN
        } else {
            visible
        };
        let mutate = ALL_KEYS | Self::SILENT_SUCCESS;
        Self([
            // V8 queries every enumerated key, including prototype collisions.
            // For direct own checks, modern engines first apply NonMasking.
            Self::CHECK_OWN,
            visible,
            visible,
            visible | mutate,
            supported | mutate,
            supported | mutate,
        ])
    }

    pub(super) fn collection(named: bool, hidden_names: bool) -> Self {
        const READ_ONLY: u8 = 1;
        const DONT_ENUM: u8 = 2;
        // Attribute bit 4 (DontDelete) stays clear: the property is configurable.
        const ALL_KEYS: u8 = 32;
        const THROW_STRICT: u8 = 64;
        let query = if named {
            READ_ONLY | DONT_ENUM | Self::CHECK_OWN
        } else {
            READ_ONLY
        };
        let visible = if named {
            query | Self::CHECK_PROTOTYPE
        } else {
            query
        };
        // Chrome 145 can query, define and delete supported names that a
        // prototype shadows. Ordinary reads and writes still see the prototype.
        let supported = if hidden_names { query } else { visible };
        let write = THROW_STRICT | Self::SILENT_SUCCESS | if named { 0 } else { ALL_KEYS };
        Self([
            supported,                // has
            visible,                  // descriptor
            visible,                  // get
            visible | write,          // set
            supported | write,        // define
            supported | THROW_STRICT, // delete
        ])
    }
}
