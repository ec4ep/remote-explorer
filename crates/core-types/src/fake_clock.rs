use crate::{Clock, MonoTime, TimeError, WallTime};
use std::{
    sync::{Mutex, MutexGuard},
    time::Duration,
};

#[derive(Clone, Copy, Debug)]
struct State {
    wall: WallTime,
    mono: MonoTime,
    submillis: u32,
}

/// Deterministic test clock (CT4), available only to tests and feature `testing`.
#[derive(Debug)]
pub struct FakeClock {
    state: Mutex<State>,
}

impl FakeClock {
    pub fn new(wall: WallTime, mono: MonoTime) -> Self {
        Self {
            state: Mutex::new(State {
                wall,
                mono,
                submillis: 0,
            }),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    /// Advance both clocks, retaining fractional milliseconds. Overflow changes nothing.
    pub fn advance(&self, duration: Duration) -> Result<(), TimeError> {
        let mut state = self.state();
        let nanos = duration.as_nanos() + u128::from(state.submillis);
        let millis = i128::from(state.wall.unix_ms()) + (nanos / 1_000_000) as i128;
        let wall = WallTime::new(
            i64::try_from(millis).map_err(|_| TimeError::Overflow)?,
            state.wall.utc_offset_seconds(),
        )?;
        let mono = state
            .mono
            .checked_add(duration)
            .ok_or(TimeError::Overflow)?;
        *state = State {
            wall,
            mono,
            submillis: (nanos % 1_000_000) as u32,
        };
        Ok(())
    }

    /// Jump the wall clock explicitly. The monotonic clock keeps its elapsed duration.
    pub fn set_wall(&self, wall: WallTime) {
        let mut state = self.state();
        state.wall = wall;
        state.submillis = 0;
    }
}

impl Clock for FakeClock {
    fn wall(&self) -> Result<WallTime, TimeError> {
        Ok(self.state().wall)
    }
    fn mono(&self) -> MonoTime {
        self.state().mono
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Clock;

    fn clock() -> FakeClock {
        FakeClock::new(
            WallTime::new(1000, 25200).unwrap(),
            MonoTime::from_elapsed(Duration::ZERO),
        )
    }

    #[test]
    fn same_script_is_deterministic_and_wall_jump_does_not_rewind_mono() {
        let first = clock();
        let second = clock();
        for clock in [&first, &second] {
            clock.advance(Duration::from_millis(250)).unwrap();
            clock.set_wall(WallTime::new(-10, -3600).unwrap());
            assert_eq!(clock.wall().unwrap().unix_ms(), -10);
            assert_eq!(clock.mono().elapsed(), Duration::from_millis(250));
            clock.advance(Duration::from_millis(15)).unwrap();
        }
        assert_eq!(first.wall(), second.wall());
        assert_eq!(first.mono(), second.mono());
        assert_eq!(first.wall().unwrap().unix_ms(), 5);
        assert_eq!(first.wall().unwrap().utc_offset_seconds(), -3600);
    }

    #[test]
    fn fractional_advances_accumulate_and_setting_wall_resets_fraction() {
        let clock = clock();
        clock.advance(Duration::from_nanos(999999)).unwrap();
        assert_eq!(clock.wall().unwrap().unix_ms(), 1000);
        clock.advance(Duration::from_nanos(1)).unwrap();
        assert_eq!(clock.wall().unwrap().unix_ms(), 1001);
        clock.advance(Duration::from_nanos(500000)).unwrap();
        clock.set_wall(WallTime::new(10, 0).unwrap());
        clock.advance(Duration::from_nanos(500000)).unwrap();
        assert_eq!(clock.wall().unwrap().unix_ms(), 10);
        assert_eq!(clock.mono().elapsed(), Duration::from_millis(2));
    }

    #[test]
    fn overflow_leaves_all_clock_state_unchanged() {
        for (wall, mono) in [(i64::MAX, Duration::ZERO), (0, Duration::MAX)] {
            let clock = FakeClock::new(
                WallTime::new(wall, 0).unwrap(),
                MonoTime::from_elapsed(mono),
            );
            let before = (clock.wall(), clock.mono());
            assert_eq!(
                clock.advance(Duration::from_millis(1)),
                Err(TimeError::Overflow)
            );
            assert_eq!((clock.wall(), clock.mono()), before);
        }
        let clock = FakeClock::new(
            WallTime::new(i64::MIN, 0).unwrap(),
            MonoTime::from_elapsed(Duration::ZERO),
        );
        clock.advance(Duration::from_millis(u64::MAX)).unwrap();
        assert_eq!(clock.wall().unwrap().unix_ms(), i64::MAX);
    }

    #[test]
    fn overflow_retains_fraction_for_the_next_successful_advance() {
        let clock = FakeClock::new(
            WallTime::new(0, 0).unwrap(),
            MonoTime::from_elapsed(Duration::MAX - Duration::from_millis(1)),
        );
        clock.advance(Duration::from_micros(500)).unwrap();
        assert_eq!(
            clock.advance(Duration::from_millis(1)),
            Err(TimeError::Overflow)
        );
        clock.advance(Duration::from_micros(500)).unwrap();
        assert_eq!(clock.wall().unwrap().unix_ms(), 1);
        assert_eq!(clock.mono().elapsed(), Duration::MAX);
    }

    #[test]
    fn concurrent_advances_do_not_lose_ticks() {
        let clock = std::sync::Arc::new(clock());
        let threads: Vec<_> = (0..4)
            .map(|_| {
                let clock = clock.clone();
                std::thread::spawn(move || {
                    for _ in 0..1000 {
                        clock.advance(Duration::from_millis(1)).unwrap();
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
        assert_eq!(clock.wall().unwrap().unix_ms(), 5000);
        assert_eq!(clock.mono().elapsed(), Duration::from_secs(4));
    }
}
