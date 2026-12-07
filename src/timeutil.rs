//! 时间工具：epochDay（Java `LocalDate.toEpochDay` 口径，1970-01-01 = 0）
//! 与本地时区（部署环境固定东八区）的换算。与宿主程序 VigorHub 的
//! `model.rs` 同一套算法，保证 `usage` 的 `day` 键对齐。

/// epochDay → `MM-DD`。
pub fn epoch_day_to_date(epoch_day: i64) -> String {
    let (_, mo, d) = epoch_day_to_ymd(epoch_day);
    format!("{mo:02}-{d:02}")
}

/// epochDay → `yyyy-MM-dd`。
pub fn epoch_day_to_iso(epoch_day: i64) -> String {
    let (y, mo, d) = epoch_day_to_ymd(epoch_day);
    format!("{y:04}-{mo:02}-{d:02}")
}

/// 本机时区相对 UTC 的偏移秒数（东八区约定，与宿主程序一致）。
pub const LOCAL_UTC_OFFSET_SECS: i64 = 8 * 3600;

/// UTC 毫秒时间戳 → 本地时区的 epochDay（跨 0 点归到对应那天）。
pub fn millis_to_local_epoch_day(ms: i64) -> i64 {
    (ms / 1000 + LOCAL_UTC_OFFSET_SECS).div_euclid(86_400)
}

/// 年月日 → epochDay（Howard Hinnant 的 days_from_civil 算法）。
pub fn ymd_to_epoch_day(y: i64, mo: i64, d: i64) -> i64 {
    let y = if mo <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400; // [0, 399]
    let mp = (mo + 9) % 12; // 3月=0 ... 2月=11
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn is_leap(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

/// epochDay → (年, 月, 日)。
fn epoch_day_to_ymd(epoch_day: i64) -> (i64, i64, i64) {
    let mut y = 1970i64;
    let mut rem = epoch_day;
    if rem < 0 {
        loop {
            y -= 1;
            rem += if is_leap(y) { 366 } else { 365 };
            if rem >= 0 {
                break;
            }
        }
    } else {
        loop {
            let days = if is_leap(y) { 366 } else { 365 };
            if rem < days {
                break;
            }
            rem -= days;
            y += 1;
        }
    }
    let month_days = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    let md = if is_leap(y) {
        let mut v = month_days;
        v[1] = 29;
        v
    } else {
        month_days
    };
    let mut mo = 1i64;
    for days in md {
        if rem < days {
            break;
        }
        rem -= days;
        mo += 1;
    }
    (y, mo, rem + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_known_dates() {
        assert_eq!(ymd_to_epoch_day(1970, 1, 1), 0);
        assert_eq!(ymd_to_epoch_day(2026, 12, 6), 20793);
        assert_eq!(epoch_day_to_iso(20793), "2026-12-06");
        assert_eq!(epoch_day_to_date(20793), "12-06");
        // 负数（1970 以前）
        assert_eq!(ymd_to_epoch_day(1969, 12, 31), -1);
        assert_eq!(epoch_day_to_iso(-1), "1969-12-31");
    }

    #[test]
    fn local_day_crosses_utc_midnight() {
        // 2026-12-06 17:00 UTC = 本地 2026-12-07 01:00
        let day = ymd_to_epoch_day(2026, 12, 6);
        let ms = (day * 86_400 + 17 * 3600) * 1000;
        assert_eq!(millis_to_local_epoch_day(ms), day + 1);
    }
}
