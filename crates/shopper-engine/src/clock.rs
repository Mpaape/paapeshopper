use std::sync::Mutex;

use time::OffsetDateTime;

/// Time is always handed to the engine through this port so tests can drive
/// expirations, leases and watch transitions deterministically.
pub trait Clock: Send + Sync {
    fn now(&self) -> OffsetDateTime;
}

#[derive(Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> OffsetDateTime {
        OffsetDateTime::now_utc()
    }
}

/// Test clock that only moves when told to.
pub struct FixedClock {
    current: Mutex<OffsetDateTime>,
}

impl FixedClock {
    pub fn new(start: OffsetDateTime) -> Self {
        Self {
            current: Mutex::new(start),
        }
    }

    pub fn advance(&self, by: time::Duration) {
        let mut guard = self.current.lock().expect("clock lock");
        *guard += by;
    }

    pub fn set(&self, to: OffsetDateTime) {
        *self.current.lock().expect("clock lock") = to;
    }
}

impl Clock for FixedClock {
    fn now(&self) -> OffsetDateTime {
        *self.current.lock().expect("clock lock")
    }
}
