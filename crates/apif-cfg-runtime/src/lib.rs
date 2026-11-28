#[cfg(not(miri))]
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

pub trait Clock {
    fn timestamp() -> i64;
    fn rfc3339() -> String;
    fn unix_millis() -> u128;
    fn unix_nanos() -> u128;
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn timestamp() -> i64 {
        std::cfg_select! {
            miri => 0,
            _ => OffsetDateTime::now_utc().unix_timestamp(),
        }
    }

    fn rfc3339() -> String {
        std::cfg_select! {
            miri => "1970-01-01T00:00:00+00:00".to_string(),
            _ => format_utc_rfc3339(OffsetDateTime::now_utc()),
        }
    }

    fn unix_millis() -> u128 {
        std::cfg_select! {
            miri => 0,
            _ => {
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis()
            },
        }
    }

    fn unix_nanos() -> u128 {
        std::cfg_select! {
            miri => 0,
            _ => {
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos()
            },
        }
    }
}

#[allow(clippy::expect_used)]
#[cfg(not(miri))]
fn format_utc_rfc3339(timestamp: OffsetDateTime) -> String {
    let formatted = timestamp
        .format(&Rfc3339)
        .expect("RFC3339 formatting a valid UTC timestamp cannot fail");
    format!("{}+00:00", formatted.trim_end_matches('Z'))
}

pub fn now_timestamp() -> i64 {
    SystemClock::timestamp()
}

pub fn now_rfc3339() -> String {
    SystemClock::rfc3339()
}

pub fn now_unix_millis() -> u128 {
    SystemClock::unix_millis()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Capability {
    ProcessSpawn,
    RealtimeClock,
    IsolatedFsIo,
}

pub const fn supports(_capability: Capability) -> bool {
    std::cfg_select! {
        miri => false,
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(miri))]
    #[test]
    fn system_clock_timestamp() {
        let ts = SystemClock::timestamp();
        assert!(
            ts > 1577836800,
            "timestamp should be after 2020-01-01, got {}",
            ts
        );
        assert!(ts < 4102444800, "timestamp should be before 2100-01-01");
    }

    #[test]
    fn system_clock_rfc3339() {
        let rfc = SystemClock::rfc3339();
        assert!(
            rfc.len() >= 20,
            "RFC3339 should be at least 20 chars, got {}",
            rfc
        );
        assert!(rfc.contains('T'), "RFC3339 should contain T separator");
    }

    #[cfg(not(miri))]
    #[test]
    fn system_clock_unix_millis() {
        let ms = SystemClock::unix_millis();
        assert!(
            ms > 1577836800000,
            "unix_millis should be after 2020, got {}",
            ms
        );
    }

    #[cfg(not(miri))]
    #[test]
    fn test_now_timestamp() {
        let ts = now_timestamp();
        assert!(ts > 1577836800);
    }

    #[test]
    fn test_now_rfc3339() {
        let rfc = now_rfc3339();
        assert!(rfc.contains('T'));
    }

    #[cfg(not(miri))]
    #[test]
    fn test_now_unix_millis() {
        let ms = now_unix_millis();
        assert!(ms > 1577836800000);
    }

    #[cfg(miri)]
    #[test]
    fn clock_uses_fixed_epoch_under_miri() {
        assert_eq!(SystemClock::timestamp(), 0);
        assert_eq!(SystemClock::unix_millis(), 0);
        assert_eq!(now_timestamp(), 0);
        assert_eq!(now_unix_millis(), 0);
        assert!(!supports(Capability::RealtimeClock));
    }

    #[test]
    fn every_capability_is_available_outside_miri() {
        #[cfg(not(miri))]
        {
            assert!(supports(Capability::RealtimeClock));
            assert!(supports(Capability::IsolatedFsIo));
        }
    }

    #[test]
    fn capability_debug() {
        let cap = Capability::RealtimeClock;
        let s = format!("{:?}", cap);
        assert!(!s.is_empty());
    }
}
