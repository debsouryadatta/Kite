//! Focus / Do Not Disturb, read from `~/Library/DoNotDisturb/DB/*.json` (best-effort).
//!
//! These files are protected: without Full Disk Access the read fails with EPERM and we report
//! "not in Focus". Format (macOS 12+, undocumented):
//! - `Assertions.json`: `data[0].storeAssertionRecords[]` lists manual activations (Control
//!   Center, Shortcuts, "for 1 hour"…). Non-empty ⇒ a Focus is on.
//! - `ModeConfigurations.json`: `data[0].modeConfigurations.<id>.triggers.triggers[]` with
//!   `enabledSetting == 2` time schedules (`timePeriod{Start,End}Time{Hour,Minute}`,
//!   `timePeriodWeekdays` bitmask with Sunday = bit 0).

use std::path::{Path, PathBuf};

use serde_json::Value;

/// Local wall-clock moment used for schedule checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalTime {
    /// 0 = Sunday … 6 = Saturday.
    pub weekday: u32,
    pub minute_of_day: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FocusRead {
    Active { mode: Option<String>, scheduled: bool },
    Inactive,
    /// The DB couldn't be read (usually no Full Disk Access) or parsed.
    Unknown(String),
}

/// Manual Focus assertion present? Returns the mode identifier of the first record.
pub fn parse_assertions(json: &str) -> Result<Option<Option<String>>, String> {
    let v: Value = serde_json::from_str(json).map_err(|e| format!("Assertions.json: {e}"))?;
    let mut found: Option<Option<String>> = None;
    for store in v.get("data").and_then(Value::as_array).into_iter().flatten() {
        let Some(records) = store.get("storeAssertionRecords").and_then(Value::as_array) else { continue };
        if let Some(rec) = records.first() {
            let mode = rec
                .pointer("/assertionDetails/assertionDetailsModeIdentifier")
                .and_then(Value::as_str)
                .map(str::to_string);
            found = Some(mode);
            break;
        }
    }
    Ok(found)
}

/// Is any enabled time schedule active at `now`? Returns the mode's name (or id).
pub fn parse_schedules(json: &str, now: LocalTime) -> Result<Option<String>, String> {
    let v: Value = serde_json::from_str(json).map_err(|e| format!("ModeConfigurations.json: {e}"))?;
    for store in v.get("data").and_then(Value::as_array).into_iter().flatten() {
        let Some(configs) = store.get("modeConfigurations").and_then(Value::as_object) else { continue };
        for (id, cfg) in configs {
            let triggers = cfg.pointer("/triggers/triggers").and_then(Value::as_array);
            for t in triggers.into_iter().flatten() {
                if trigger_active(t, now) {
                    let name = cfg.pointer("/mode/name").and_then(Value::as_str).unwrap_or(id);
                    return Ok(Some(name.to_string()));
                }
            }
        }
    }
    Ok(None)
}

fn trigger_active(t: &Value, now: LocalTime) -> bool {
    if t.get("enabledSetting").and_then(Value::as_i64) != Some(2) {
        return false;
    }
    let num = |k: &str| t.get(k).and_then(Value::as_u64).map(|n| n as u32);
    let (Some(sh), Some(sm), Some(eh), Some(em)) = (
        num("timePeriodStartTimeHour"),
        num("timePeriodStartTimeMinute"),
        num("timePeriodEndTimeHour"),
        num("timePeriodEndTimeMinute"),
    ) else {
        return false; // not a time schedule (app/location triggers)
    };
    let start = sh * 60 + sm;
    let end = eh * 60 + em;
    let days = num("timePeriodWeekdays").filter(|d| *d != 0).unwrap_or(0x7f);
    let on_day = |wd: u32| days & (1 << (wd % 7)) != 0;
    let now_m = now.minute_of_day;
    if start < end {
        on_day(now.weekday) && now_m >= start && now_m < end
    } else if start > end {
        // Crosses midnight: the evening part belongs to today, the morning part to yesterday.
        (now_m >= start && on_day(now.weekday)) || (now_m < end && on_day(now.weekday + 6))
    } else {
        false
    }
}

pub fn read_focus_at(db_dir: &Path, now: LocalTime) -> FocusRead {
    let assertions = match std::fs::read_to_string(db_dir.join("Assertions.json")) {
        Ok(s) => s,
        Err(e) => return FocusRead::Unknown(format!("Assertions.json unreadable ({e}); reading it needs Full Disk Access")),
    };
    match parse_assertions(&assertions) {
        Ok(Some(mode)) => return FocusRead::Active { mode, scheduled: false },
        Ok(None) => {}
        Err(e) => return FocusRead::Unknown(e),
    }
    match std::fs::read_to_string(db_dir.join("ModeConfigurations.json")) {
        Ok(s) => match parse_schedules(&s, now) {
            Ok(Some(name)) => FocusRead::Active { mode: Some(name), scheduled: true },
            Ok(None) => FocusRead::Inactive,
            Err(e) => FocusRead::Unknown(e),
        },
        // Assertions said "nothing manual"; a missing config just means no schedules.
        Err(_) => FocusRead::Inactive,
    }
}

pub fn default_db_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Library/DoNotDisturb/DB"))
}

/// The current local weekday and minute, from libc `localtime_r`.
pub fn local_now() -> LocalTime {
    #[repr(C)]
    struct Tm {
        sec: i32,
        min: i32,
        hour: i32,
        mday: i32,
        mon: i32,
        year: i32,
        wday: i32,
        yday: i32,
        isdst: i32,
        gmtoff: i64,
        zone: *const std::ffi::c_char,
    }
    unsafe extern "C" {
        fn time(t: *mut i64) -> i64;
        fn localtime_r(t: *const i64, out: *mut Tm) -> *mut Tm;
    }
    // SAFETY: Tm matches Darwin's `struct tm`; both calls only write into our locals.
    unsafe {
        let t = time(std::ptr::null_mut());
        let mut tm: Tm = std::mem::zeroed();
        if localtime_r(&t, &mut tm).is_null() {
            return LocalTime { weekday: 0, minute_of_day: 0 };
        }
        LocalTime { weekday: tm.wday.clamp(0, 6) as u32, minute_of_day: (tm.hour * 60 + tm.min).clamp(0, 1439) as u32 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ASSERT_ON: &str = r#"{"data":[{"storeAssertionRecords":[{"assertionUUID":"A1B2","assertionSource":{"assertionClientIdentifier":"com.apple.controlcenter"},"assertionStartDateTimestamp":786000000.5,"assertionDetails":{"assertionDetailsIdentifier":"com.apple.controlcenter.dnd.toggle","assertionDetailsModeIdentifier":"com.apple.donotdisturb.mode.default","assertionDetailsReason":"user-action"}}],"header":{"timestamp":786000000.5}}],"header":{"version":3}}"#;
    const ASSERT_OFF: &str = r#"{"data":[{"storeInvalidationRecords":[{"invalidationReason":"user-action"}],"header":{}}],"header":{"version":3}}"#;
    const ASSERT_EMPTY_LIST: &str = r#"{"data":[{"storeAssertionRecords":[]}]}"#;

    fn configs(enabled: i64, sh: u32, eh: u32, days: u32) -> String {
        format!(
            r#"{{"data":[{{"modeConfigurations":{{"com.apple.sleep.sleep-mode":{{"mode":{{"name":"Sleep","modeIdentifier":"com.apple.sleep.sleep-mode"}},"triggers":{{"triggers":[{{"class":"DNDModeConfigurationScheduleTrigger","enabledSetting":{enabled},"timePeriodStartTimeHour":{sh},"timePeriodStartTimeMinute":30,"timePeriodEndTimeHour":{eh},"timePeriodEndTimeMinute":0,"timePeriodWeekdays":{days}}}]}}}},"com.apple.focus.work":{{"mode":{{"name":"Work"}},"triggers":{{"triggers":[]}}}}}}}}]}}"#
        )
    }

    fn at(weekday: u32, h: u32, m: u32) -> LocalTime {
        LocalTime { weekday, minute_of_day: h * 60 + m }
    }

    #[test]
    fn manual_assertion() {
        assert_eq!(parse_assertions(ASSERT_ON).unwrap(), Some(Some("com.apple.donotdisturb.mode.default".into())));
        assert_eq!(parse_assertions(ASSERT_OFF).unwrap(), None);
        assert_eq!(parse_assertions(ASSERT_EMPTY_LIST).unwrap(), None);
        assert_eq!(parse_assertions("{}").unwrap(), None);
        assert!(parse_assertions("not json").is_err());
    }

    #[test]
    fn daytime_schedule() {
        let c = configs(2, 9, 17, 0b011_1110); // Mon–Fri 09:30–17:00
        assert_eq!(parse_schedules(&c, at(1, 10, 0)).unwrap().as_deref(), Some("Sleep"));
        assert_eq!(parse_schedules(&c, at(1, 9, 29)).unwrap(), None);
        assert_eq!(parse_schedules(&c, at(1, 17, 0)).unwrap(), None);
        assert_eq!(parse_schedules(&c, at(0, 10, 0)).unwrap(), None, "Sunday is off");
        assert_eq!(parse_schedules(&configs(1, 9, 17, 0), at(1, 10, 0)).unwrap(), None, "disabled");
    }

    #[test]
    fn overnight_schedule() {
        let c = configs(2, 22, 7, 0b000_0001 << 5); // Fridays 22:30 → Sat 07:00
        assert!(parse_schedules(&c, at(5, 23, 0)).unwrap().is_some());
        assert!(parse_schedules(&c, at(6, 6, 59)).unwrap().is_some(), "Saturday morning belongs to Friday");
        assert!(parse_schedules(&c, at(6, 23, 0)).unwrap().is_none());
        assert!(parse_schedules(&c, at(5, 6, 0)).unwrap().is_none());
        let every = configs(2, 22, 7, 0);
        assert!(parse_schedules(&every, at(3, 2, 0)).unwrap().is_some());
    }

    #[test]
    fn unreadable_dir_is_unknown() {
        let r = read_focus_at(Path::new("/nonexistent/kite-dnd"), at(1, 1, 1));
        assert!(matches!(r, FocusRead::Unknown(_)));
    }

    #[test]
    fn reads_files_from_dir() {
        let dir = std::env::temp_dir().join(format!("kite-dnd-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Assertions.json"), ASSERT_OFF).unwrap();
        std::fs::write(dir.join("ModeConfigurations.json"), configs(2, 9, 17, 0)).unwrap();
        assert_eq!(read_focus_at(&dir, at(2, 12, 0)), FocusRead::Active { mode: Some("Sleep".into()), scheduled: true });
        assert_eq!(read_focus_at(&dir, at(2, 20, 0)), FocusRead::Inactive);
        std::fs::write(dir.join("Assertions.json"), ASSERT_ON).unwrap();
        assert!(matches!(read_focus_at(&dir, at(2, 20, 0)), FocusRead::Active { scheduled: false, .. }));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn local_now_is_sane() {
        let n = local_now();
        assert!(n.weekday < 7 && n.minute_of_day < 1440);
    }
}
