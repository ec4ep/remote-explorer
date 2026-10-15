#![cfg(test)]

use cpfs_core_types::{CivilDateTime, PeerWallTime, TimeError, WallTime};
use proptest::prelude::*;
use std::time::Duration;

proptest! {
    #[test]
    fn age_matches_wide_integer_arithmetic(now in any::<i64>(), peer in any::<i64>()) {
        let age = PeerWallTime::new(peer).approx_age(WallTime::new(now, 0).unwrap());
        let expected = if now < peer { None } else {
            Some(Duration::from_millis((i128::from(now) - i128::from(peer)) as u64))
        };
        prop_assert_eq!(age, expected);
    }

    #[test]
    fn calendar_round_trip(millis in 0_i64..=253_402_300_799_999, offset in -86_399_i32..=86_399) {
        let wall = WallTime::new(millis, offset).unwrap();
        let local_millis = i128::from(millis) + i128::from(offset) * 1000;
        if (0..=253_402_300_799_999).contains(&local_millis) {
            let civil = wall.to_local_civil().unwrap();
            prop_assert_eq!(civil.to_wall(offset).unwrap().unix_ms(), millis - millis.rem_euclid(1000));
        } else {
            prop_assert_eq!(wall.to_local_civil(), Err(TimeError::CivilOutOfRange));
        }
    }

    #[test]
    fn arbitrary_time_and_calendar_inputs_do_not_panic(millis in any::<i64>(), offset in any::<i32>(), year in any::<u16>(), fields in any::<[u8; 5]>()) {
        if let Ok(wall) = WallTime::new(millis, offset) { let _civil = wall.to_local_civil(); }
        let _civil = CivilDateTime::new(year, fields[0], fields[1], fields[2], fields[3], fields[4]);
    }
}

#[test]
fn calendar_matches_independent_python_fixture() {
    let mut rows = 0;
    for row in include_str!("fixtures/civil.txt")
        .lines()
        .filter(|row| !row.starts_with('#'))
    {
        let values: Vec<i64> = row
            .split_whitespace()
            .map(|value| value.parse().unwrap())
            .collect();
        assert_eq!(values.len(), 8);
        let offset = i32::try_from(values[1]).unwrap();
        let expected = CivilDateTime::new(
            values[2] as u16,
            values[3] as u8,
            values[4] as u8,
            values[5] as u8,
            values[6] as u8,
            values[7] as u8,
        )
        .unwrap();
        let wall = WallTime::new(values[0], offset).unwrap();
        assert_eq!(wall.to_local_civil(), Ok(expected), "fixture: {row}");
        assert_eq!(
            expected.to_wall(offset).unwrap().unix_ms(),
            values[0] - values[0].rem_euclid(1000)
        );
        rows += 1;
    }
    assert_eq!(rows, 3035);
}

#[test]
fn calendar_rejects_invalid_dates_and_handles_timezone_boundaries() {
    assert!(CivilDateTime::new(2028, 2, 29, 0, 0, 0).is_ok());
    for fields in [
        (1969, 1, 1, 0, 0, 0),
        (10000, 1, 1, 0, 0, 0),
        (2100, 2, 29, 0, 0, 0),
        (2026, 0, 1, 0, 0, 0),
        (2026, 13, 1, 0, 0, 0),
        (2026, 1, 0, 0, 0, 0),
        (2026, 1, 32, 0, 0, 0),
        (2026, 1, 1, 24, 0, 0),
        (2026, 1, 1, 0, 60, 0),
        (2026, 1, 1, 0, 0, 60),
    ] {
        assert_eq!(
            CivilDateTime::new(fields.0, fields.1, fields.2, fields.3, fields.4, fields.5),
            Err(TimeError::CivilOutOfRange)
        );
    }
    assert_eq!(
        WallTime::new(-1, 0).unwrap().to_local_civil(),
        Err(TimeError::CivilOutOfRange)
    );
    assert_eq!(
        WallTime::new(i64::MAX, 86399).unwrap().to_local_civil(),
        Err(TimeError::CivilOutOfRange)
    );
    assert_eq!(
        WallTime::new(-1, 1)
            .unwrap()
            .to_local_civil()
            .unwrap()
            .parts(),
        (1970, 1, 1, 0, 0, 0)
    );
    let example = CivilDateTime::new(2026, 10, 1, 21, 30, 45).unwrap();
    assert_eq!(
        example.to_wall(25200).unwrap().to_local_civil(),
        Ok(example)
    );
    assert_eq!(example.to_wall(i32::MAX), Err(TimeError::OffsetOutOfRange));
}
