//! Values shared by the Rust owner and the C++ engine task wait ABI.
pub const IDLE: u64 = u64::MAX;
pub const RESOURCES: u64 = u64::MAX - 1;
pub const LOADED: u64 = u64::MAX - 2;
pub const EXIT: u64 = u64::MAX - 3;
pub const DOM_CONTENT_LOADED: u64 = u64::MAX - 4;

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    Idle,
    Resources,
    Loaded,
    Exit,
    DomContentLoaded,
}

#[allow(dead_code)]
pub fn decode(value: u64) -> Option<Control> {
    match value {
        IDLE => Some(Control::Idle),
        RESOURCES => Some(Control::Resources),
        LOADED => Some(Control::Loaded),
        EXIT => Some(Control::Exit),
        DOM_CONTENT_LOADED => Some(Control::DomContentLoaded),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_values_round_trip_and_deadlines_remain_data() {
        assert_eq!(decode(IDLE), Some(Control::Idle));
        assert_eq!(decode(RESOURCES), Some(Control::Resources));
        assert_eq!(decode(LOADED), Some(Control::Loaded));
        assert_eq!(decode(EXIT), Some(Control::Exit));
        assert_eq!(decode(DOM_CONTENT_LOADED), Some(Control::DomContentLoaded));
        assert_eq!(decode(u64::MAX - 5), None);
        assert_eq!(decode(0), None);
    }
}
