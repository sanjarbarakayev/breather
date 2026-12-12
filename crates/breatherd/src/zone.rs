use breather_proto::{Pressure, Zone};

pub const GREEN_MIN: u64 = 3 << 30;
pub const RED_BELOW: u64 = 3 << 29;
pub const SWAP_GROWTH_RED: u64 = 1 << 30;

pub fn zone(available: u64, pressure: Pressure, swap_growth_5m: i64) -> Zone {
    if pressure == Pressure::Critical
        || available < RED_BELOW
        || swap_growth_5m > SWAP_GROWTH_RED as i64
    {
        Zone::Red
    } else if pressure == Pressure::Warn || available < GREEN_MIN {
        Zone::Yellow
    } else {
        Zone::Green
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn available_thresholds() {
        assert_eq!(zone(3 << 30, Pressure::Normal, 0), Zone::Green);
        assert_eq!(zone((3 << 30) - 1, Pressure::Normal, 0), Zone::Yellow);
        assert_eq!(zone(3 << 29, Pressure::Normal, 0), Zone::Yellow);
        assert_eq!(zone((3 << 29) - 1, Pressure::Normal, 0), Zone::Red);
    }

    #[test]
    fn pressure_overrides_available() {
        assert_eq!(zone(8 << 30, Pressure::Warn, 0), Zone::Yellow);
        assert_eq!(zone(8 << 30, Pressure::Critical, 0), Zone::Red);
    }

    #[test]
    fn swap_growth() {
        assert_eq!(zone(8 << 30, Pressure::Normal, (1 << 30) + 1), Zone::Red);
        assert_eq!(zone(8 << 30, Pressure::Normal, -(5 << 30)), Zone::Green);
    }
}
