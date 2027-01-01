    use super::*;
    use chrono::{FixedOffset, LocalResult, NaiveDate};

    /// Berlin in 2026: summer time from 29 March, 01:00 UTC, to 25 October, 01:00 UTC.
    #[derive(Clone)]
    struct Berlin;
    impl Berlin {
        fn hours(time: &NaiveDateTime) -> i32 {
            let day = |month, day| NaiveDate::from_ymd_opt(2026, month, day).unwrap().and_hms_opt(1, 0, 0).unwrap();
            if (day(3, 29)..day(10, 25)).contains(time) { 2 } else { 1 }
        }
    }
    impl TimeZone for Berlin {
        type Offset = FixedOffset;
        fn from_offset(_: &FixedOffset) -> Self {
            Berlin
        }
        fn offset_from_local_date(&self, _: &NaiveDate) -> LocalResult<FixedOffset> {
            LocalResult::None
        }
        fn offset_from_local_datetime(&self, local: &NaiveDateTime) -> LocalResult<FixedOffset> {
            let fits = |h: i32| Berlin::hours(&(*local - chrono::Duration::hours(h.into()))) == h;
            let east = |h: i32| FixedOffset::east_opt(h * 3600).unwrap();
            match (fits(2), fits(1)) {
                (true, true) => LocalResult::Ambiguous(east(2), east(1)),
                (true, false) => LocalResult::Single(east(2)),
                (false, true) => LocalResult::Single(east(1)),
                (false, false) => LocalResult::None,
            }
        }
        fn offset_from_utc_date(&self, _: &NaiveDate) -> FixedOffset {
            FixedOffset::east_opt(3600).unwrap()
        }
        fn offset_from_utc_datetime(&self, utc: &NaiveDateTime) -> FixedOffset {
            FixedOffset::east_opt(Berlin::hours(utc) * 3600).unwrap()
        }
    }

    #[test]
    fn wall_clock_times_follow_summer_time() {
        let utc = |s: &str| {
            let time = NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S").unwrap();
            Utc.timestamp_millis_opt(wall_clock_millis(&Berlin, time)).unwrap().format("%Y-%m-%d %H:%M:%S").to_string()
        };
        assert_eq!(utc("2026-01-10 09:30:00"), "2026-01-10 08:30:00");
        assert_eq!(utc("2026-07-01 00:30:00"), "2026-06-30 22:30:00");
        assert_eq!(utc("2026-10-25 02:30:00"), "2026-10-25 00:30:00", "this time comes twice");
        assert_eq!(utc("2026-03-29 02:30:00"), "2026-03-29 01:30:00", "this time does not exist");
    }
