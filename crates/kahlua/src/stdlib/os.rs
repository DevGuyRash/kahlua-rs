//! `OsLib`: Kahlua's os library, reading the state's clock.
//!
//! Kahlua formats dates through `java.util.Calendar` in `TimeZone.getDefault()`, and in UTC
//! when the format starts with `!`. This port has one zone, UTC, so both forms agree; a
//! Java local zone cannot be reproduced without the zone database. Dates follow the
//! proleptic Gregorian calendar with a signed year, which is Java's own answer from the
//! Gregorian cutover (1582-10-15) onwards.

use crate::{
    Ctx, Error, Lua, NativeFn, Ret, TableRef, Value,
    java::{self, class},
};

/// `OsLib.TIME_DIVIDEND` and its inverse, which Kahlua multiplies by rather than dividing.
const TIME_DIVIDEND: f64 = 1000.0;
const TIME_DIVIDEND_INVERTED: f64 = 1.0 / TIME_DIVIDEND;
const MILLIS_PER_DAY: i64 = 1000 * 60 * 60 * 24;
const DEFAULT_FORMAT: &str = "%c";
const PERCENT: u16 = b'%' as u16;
const BANG: u16 = b'!' as u16;
const TABLE_FORMAT: &[u16] = &[b'*' as u16, b't' as u16];
/// `TimeZone.getTimeZone("UTC").getID()`.
const ZONE_ID: &str = "UTC";

const SHORT_DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const LONG_DAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];
const SHORT_MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
const LONG_MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

pub fn register(lua: &mut Lua) -> Result<(), Error> {
    let table = lua.heap_mut().new_table()?;
    // OsLib.java:38-53 registers them in this order.
    let functions: &[(&str, &str, NativeFn)] = &[
        ("date", "os.date", date),
        ("difftime", "os.difftime", difftime),
        ("time", "os.time", time),
    ];
    for &(key, name, function) in functions {
        lua.register_java_native(table, key, name, function, crate::vm::JavaNativeIdentity::OsLib)?;
    }
    lua.set_global("os", Value::Table(table))
}

/// Days from 1970-01-01 to a proleptic Gregorian date, for a month in 1..=12.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let shifted = if month <= 2 { year - 1 } else { year };
    let era = if shifted >= 0 { shifted } else { shifted - 399 } / 400;
    let year_of_era = shifted - era * 400;
    let march_month = (month + 9) % 12;
    let day_of_year = (153 * march_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// The proleptic Gregorian date of a day count from 1970-01-01.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let shifted = days + 719_468;
    let era = if shifted >= 0 { shifted } else { shifted - 146_096 } / 146_097;
    let day_of_era = shifted - era * 146_097;
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let march_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * march_month + 2) / 5 + 1;
    let month = if march_month < 10 {
        march_month + 3
    } else {
        march_month - 9
    };
    (if month <= 2 { year + 1 } else { year }, month, day)
}

/// A moment in UTC, in the fields Java's `Calendar` reports for it.
struct Civil {
    year: i64,
    /// 1..=12, one more than `Calendar.MONTH`.
    month: i64,
    day: i64,
    hour: i64,
    minute: i64,
    second: i64,
    milli: i64,
    /// `Calendar.DAY_OF_WEEK`: 1 is Sunday.
    day_of_week: i64,
    epoch_day: i64,
}

impl Civil {
    fn new(millis: i64) -> Self {
        let epoch_day = millis.div_euclid(MILLIS_PER_DAY);
        let time = millis.rem_euclid(MILLIS_PER_DAY);
        let (year, month, day) = civil_from_days(epoch_day);
        Self {
            year,
            month,
            day,
            hour: time / (1000 * 60 * 60),
            minute: time / (1000 * 60) % 60,
            second: time / 1000 % 60,
            milli: time % 1000,
            // 1970-01-01 was a Thursday, which is Calendar.DAY_OF_WEEK 5.
            day_of_week: (epoch_day + 4).rem_euclid(7) + 1,
            epoch_day,
        }
    }

    /// `OsLib.getDayOfYear`, which subtracts January 1 at the same time of day: that leaves a
    /// whole number of days, so its `ceil` is exact and January 1 itself answers 0.
    fn day_of_year(&self) -> i64 {
        self.epoch_day - days_from_civil(self.year, 1, 1)
    }

    /// `OsLib.getWeekOfYear`. Kahlua moves a copy of January 1 forward to the start of the
    /// first week and divides the difference; both dates keep the same time of day, so
    /// dividing whole days by 7 is the same arithmetic.
    fn week_of_year(&self, week_starts_sunday: bool, jan1_midweek: bool) -> i64 {
        let january1 = days_from_civil(self.year, 1, 1);
        let day_of_week = (january1 + 4).rem_euclid(7) + 1;
        // The Java is `if (sunday && dow != SUNDAY) ... else if (dow != MONDAY) ...`, so a
        // year that starts on a Sunday takes the second branch whichever week start is asked.
        let first_day = if week_starts_sunday && day_of_week != 1 {
            (7 - day_of_week) + 1
        } else if day_of_week != 2 {
            (7 - day_of_week + 1) + 1
        } else {
            1
        };
        let mut week = (self.epoch_day - (january1 + first_day - 1)) / 7;
        if jan1_midweek && 7 - day_of_week >= 4 {
            week += 1;
        }
        week
    }
}

/// `OsLib.format2Digits`, which prefixes a zero to anything below ten.
fn format2(value: i64) -> String {
    if value < 10 {
        format!("0{value}")
    } else {
        value.to_string()
    }
}

/// `java.util.Date.toString`: "EEE MMM dd HH:mm:ss zzz yyyy" in English, in the default zone.
fn date_to_string(time: &Civil) -> String {
    format!(
        "{} {} {:02} {:02}:{:02}:{:02} {ZONE_ID} {}",
        SHORT_DAYS[(time.day_of_week - 1) as usize],
        SHORT_MONTHS[(time.month - 1) as usize],
        time.day,
        time.hour,
        time.minute,
        time.second,
        time.year
    )
}

/// `OsLib.strftime`. `None` is the Java method's null, which the buffer writes as "null".
fn strftime(unit: u16, time: &Civil) -> Option<String> {
    let day = (time.day_of_week - 1) as usize;
    let month = (time.month - 1) as usize;
    Some(match char::from_u32(u32::from(unit))? {
        'a' => SHORT_DAYS[day].to_string(),
        'A' => LONG_DAYS[day].to_string(),
        'b' | 'h' => SHORT_MONTHS[month].to_string(),
        'B' => LONG_MONTHS[month].to_string(),
        'c' => date_to_string(time),
        'C' => (time.year / 100).to_string(),
        'd' => format2(time.day),
        'D' => format!("{}/{}/{}", format2(time.month), format2(time.day), time.year % 100),
        // Kahlua pads to two digits and then prefixes a space, so a single digit takes three.
        'e' if time.day < 10 => format!(" {}", format2(time.day)),
        'e' => format2(time.day),
        'H' => format2(time.hour),
        // Calendar.HOUR is the twelve-hour clock from 0, so noon and midnight are "00".
        'I' => format2(time.hour % 12),
        'j' => time.day_of_year().to_string(),
        'm' => format2(time.month),
        'M' => format2(time.minute),
        'n' => "\n".to_string(),
        'p' => if time.hour < 12 { "AM" } else { "PM" }.to_string(),
        'r' => format!(
            "{}:{}:{} {}",
            format2(time.hour % 12),
            format2(time.minute),
            format2(time.second),
            if time.hour < 12 { "AM" } else { "PM" }
        ),
        'R' => format!("{}:{}", format2(time.hour), format2(time.minute)),
        'S' => format2(time.second),
        'U' => time.week_of_year(true, false).to_string(),
        'V' => time.week_of_year(false, true).to_string(),
        'w' => (time.day_of_week - 1).to_string(),
        'W' => time.week_of_year(false, false).to_string(),
        'y' => (time.year % 100).to_string(),
        'Y' => time.year.to_string(),
        'Z' => ZONE_ID.to_string(),
        _ => return None,
    })
}

/// `OsLib.formatTime`: a `%` at the very end of the format is a literal.
fn format_time(format: &[u16], time: &Civil) -> Vec<u16> {
    let mut out = Vec::with_capacity(format.len());
    let mut index = 0;
    while index < format.len() {
        if format[index] != PERCENT || index + 1 == format.len() {
            out.push(format[index]);
        } else {
            index += 1;
            let text = strftime(format[index], time).unwrap_or_else(|| "null".to_string());
            out.extend(text.encode_utf16());
        }
        index += 1;
    }
    out
}

/// `OsLib.getdate`, which reads the first character of the format and then two of them, so a
/// shorter format raises Java's own index error. The wording of those two messages belongs to
/// the JVM: these are what a current JDK (27) says, while a JDK from 9 to 21 words the second
/// as "begin 0, end 2, length 1".
fn getdate(ctx: &mut Ctx<'_>, format: &[u16], millis: i64) -> Result<Ret, Error> {
    let Some(&first) = format.first() else {
        return Err(Error::java(
            crate::error::JavaException::StringIndex,
            "Index 0 out of bounds for length 0",
        ));
    };
    let start = usize::from(first == BANG);
    if format.len() < start + 2 {
        // A dialect that formats a short format as it stands (`Dialect::tolerant_date_format`) answers
        // what is there: nothing for "!", and "%" for a format that ends in one.
        if ctx.dialect().tolerant_date_format {
            let units = format_time(&format[start.min(format.len())..], &Civil::new(millis));
            let value = Value::Str(ctx.heap().intern_units(&units)?);
            ctx.push(value)?;
            return Ok(Ret::Values(1));
        }
        return Err(Error::java(
            crate::error::JavaException::StringIndex,
            format!(
                "Range [{start}, {}) out of bounds for length {}",
                start + 2,
                format.len()
            ),
        ));
    }
    let time = Civil::new(millis);
    let value = if &format[start..start + 2] == TABLE_FORMAT {
        Value::Table(table_from_date(ctx, &time)?)
    } else {
        let units = format_time(&format[start..], &time);
        Value::Str(ctx.heap().intern_units(&units)?)
    };
    ctx.push(value)?;
    Ok(Ret::Values(1))
}

/// `OsLib.getTableFromDate`, in its own field order.
fn table_from_date(ctx: &mut Ctx<'_>, time: &Civil) -> Result<TableRef, Error> {
    let table = ctx.heap().new_table()?;
    let fields = [
        ("year", time.year),
        ("month", time.month),
        ("day", time.day),
        ("hour", time.hour),
        ("min", time.minute),
        ("sec", time.second),
        ("wday", time.day_of_week),
        ("yday", time.day_of_year()),
        ("milli", time.milli),
    ];
    for (name, value) in fields {
        let key = Value::Str(ctx.heap().intern(name)?);
        ctx.heap().rawset(table, key, Value::Number(value as f64))?;
    }
    Ok(table)
}

/// `KahluaUtil.fromDouble`, which casts to `Double` and reads it: a missing field is a null.
fn number_field(ctx: &Ctx<'_>, table: TableRef, name: &str, default: Option<i32>) -> Result<i32, Error> {
    match (ctx.vm.named_get(table, name)?, default) {
        (Value::Number(number), _) => Ok(number as i32),
        (Value::Nil, Some(default)) => Ok(default),
        (Value::Nil, None) => Err(java::from_double_null(ctx.dialect())),
        (value, _) => Err(ctx.vm.cast_error(value, class::DOUBLE)),
    }
}

/// `OsLib.getDateFromTable`, whose `Calendar` resolves out-of-range fields leniently.
fn date_from_table(ctx: &Ctx<'_>, table: TableRef) -> Result<i64, Error> {
    let year = number_field(ctx, table, "year", None)?;
    let month = number_field(ctx, table, "month", None)?;
    let day = number_field(ctx, table, "day", None)?;
    let hour = number_field(ctx, table, "hour", Some(0))?;
    let minute = number_field(ctx, table, "min", Some(0))?;
    let second = number_field(ctx, table, "sec", Some(0))?;
    let milli = number_field(ctx, table, "milli", Some(0))?;
    let months = i64::from(year) * 12 + i64::from(month) - 1;
    let (year, month) = (months.div_euclid(12), months.rem_euclid(12) + 1);
    let days = days_from_civil(year, month, 1) + i64::from(day) - 1;
    let millis = i128::from(days) * i128::from(MILLIS_PER_DAY)
        + i128::from(hour) * 60 * 60 * 1000
        + i128::from(minute) * 60 * 1000
        + i128::from(second) * 1000
        + i128::from(milli);
    // A Calendar this far out answers for its own overflow; the port clamps instead.
    Ok(millis.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64)
}

fn time(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    let millis = if ctx.nargs() == 0 {
        ctx.now_ms()
    } else {
        let value = ctx.require_arg(1, "time")?;
        let Value::Table(table) = value else {
            return Err(ctx.vm.cast_error(value, class::KAHLUA_TABLE));
        };
        date_from_table(ctx, table)?
    };
    ctx.push(Value::Number(millis as f64 * TIME_DIVIDEND_INVERTED))?;
    Ok(Ret::Values(1))
}

fn difftime(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    let later = ctx.check_number(1, "difftime")?;
    let earlier = ctx.check_number(2, "difftime")?;
    // `OsLib.difftime` boxes the difference through `KahluaUtil.toDouble` (`Dialect::boxed`).
    let difference = ctx.vm.dialect.boxed(later - earlier);
    ctx.push(Value::Number(difference))?;
    Ok(Ret::Values(1))
}

fn date(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    if ctx.nargs() == 0 {
        let millis = ctx.now_ms();
        let format: Vec<u16> = DEFAULT_FORMAT.encode_utf16().collect();
        return getdate(ctx, &format, millis);
    }
    let format = ctx.check_str(1, "date")?;
    let format: Vec<u16> = ctx.heap().string(format).units().collect();
    let millis = if ctx.nargs() == 1 {
        ctx.now_ms()
    } else {
        (ctx.check_number(2, "date")? * TIME_DIVIDEND) as i64
    };
    getdate(ctx, &format, millis)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::Clock;

    /// A state whose clock stands still at `millis`.
    fn fixed(millis: i64) -> Lua {
        let mut lua = Lua::new_bare();
        lua.set_clock(Clock::Fixed {
            start_ms: millis,
            step_ms: 0,
        });
        lua
    }

    fn call(lua: &mut Lua, name: &str, args: &[Value]) -> Result<Vec<Value>, Error> {
        let Value::Table(library) = lua.get_global("os") else {
            panic!("os library is registered");
        };
        let key = lua.heap().find_string(name).expect("the name is interned");
        let function = lua.heap().rawget(library, Value::Str(key));
        assert!(!function.is_nil(), "os.{name} is registered");
        lua.call(function, args)
    }

    fn one(lua: &mut Lua, name: &str, args: &[Value]) -> Value {
        call(lua, name, args).unwrap().first().copied().unwrap_or(Value::Nil)
    }

    fn formatted(lua: &mut Lua, format: &str, seconds: f64) -> String {
        let format = Value::Str(lua.heap_mut().intern(format).unwrap());
        match one(lua, "date", &[format, Value::Number(seconds)]) {
            Value::Str(string) => lua.heap().string(string).to_utf8_lossy(),
            other => panic!("os.date returned {other:?}"),
        }
    }

    fn table_date(lua: &mut Lua, format: &str, seconds: f64) -> Vec<(String, f64)> {
        let format = Value::Str(lua.heap_mut().intern(format).unwrap());
        let Value::Table(table) = one(lua, "date", &[format, Value::Number(seconds)]) else {
            panic!("os.date did not return a table");
        };
        lua.heap()
            .table(table)
            .entries()
            .map(|(key, value)| match (key, value) {
                (Value::Str(key), Value::Number(value)) => (lua.heap().string(key).to_utf8_lossy(), value),
                pair => panic!("unexpected field {pair:?}"),
            })
            .collect()
    }

    fn time_of(lua: &mut Lua, fields: &[(&str, f64)]) -> f64 {
        let table = lua.heap_mut().new_table().unwrap();
        for &(name, value) in fields {
            let key = Value::Str(lua.heap_mut().intern(name).unwrap());
            lua.heap_mut().rawset(table, key, Value::Number(value)).unwrap();
        }
        match one(lua, "time", &[Value::Table(table)]) {
            Value::Number(seconds) => seconds,
            other => panic!("os.time returned {other:?}"),
        }
    }

    fn failure(lua: &mut Lua, name: &str, args: &[Value]) -> String {
        let error = call(lua, name, args).unwrap_err();
        error.message.as_deref().unwrap_or("<raised value>").to_string()
    }

    /// 2008-10-31T08:00:00Z, the instant tests/upstream/os.lua calls halloween.
    const HALLOWEEN: f64 = 1_225_440_000.0;

    #[test]
    fn the_library_holds_kahluas_three_functions_in_order() {
        let lua = Lua::new_bare();
        let Value::Table(library) = lua.get_global("os") else {
            panic!("os library is registered");
        };
        let names: Vec<String> = lua
            .heap()
            .table(library)
            .entries()
            .map(|(key, _)| match key {
                Value::Str(key) => lua.heap().string(key).to_utf8_lossy(),
                other => panic!("unexpected key {other:?}"),
            })
            .collect();
        assert_eq!(names, ["date", "difftime", "time"]);
    }

    #[test]
    fn the_table_form_holds_the_fields_upstreams_test_expects() {
        // tests/upstream/os.lua:21-32 for every field but milli, which it reaches through
        // os.time(os.date("*t", t)) instead.
        let mut lua = Lua::new_bare();
        assert_eq!(
            table_date(&mut lua, "!*t", HALLOWEEN),
            [
                ("year".to_string(), 2008.0),
                ("month".to_string(), 10.0),
                ("day".to_string(), 31.0),
                ("hour".to_string(), 8.0),
                ("min".to_string(), 0.0),
                ("sec".to_string(), 0.0),
                ("wday".to_string(), 6.0),
                ("yday".to_string(), 304.0),
                ("milli".to_string(), 0.0),
            ]
        );
        // The port's zone is UTC, so "*t" answers the same as "!*t".
        assert_eq!(
            table_date(&mut lua, "*t", HALLOWEEN),
            table_date(&mut lua, "!*t", HALLOWEEN)
        );
        // 2008-10-31T23:54:56.789Z: a late hour and a millisecond field.
        assert_eq!(
            table_date(&mut lua, "!*t", 1_225_497_296.789),
            [
                ("year".to_string(), 2008.0),
                ("month".to_string(), 10.0),
                ("day".to_string(), 31.0),
                ("hour".to_string(), 23.0),
                ("min".to_string(), 54.0),
                ("sec".to_string(), 56.0),
                ("wday".to_string(), 6.0),
                ("yday".to_string(), 304.0),
                ("milli".to_string(), 789.0),
            ]
        );
        // 1970-01-01T00:00:00Z, a Thursday, and the millisecond before it.
        assert_eq!(
            table_date(&mut lua, "!*t", 0.0),
            [
                ("year".to_string(), 1970.0),
                ("month".to_string(), 1.0),
                ("day".to_string(), 1.0),
                ("hour".to_string(), 0.0),
                ("min".to_string(), 0.0),
                ("sec".to_string(), 0.0),
                ("wday".to_string(), 5.0),
                ("yday".to_string(), 0.0),
                ("milli".to_string(), 0.0),
            ]
        );
        assert_eq!(
            table_date(&mut lua, "!*t", -0.001),
            [
                ("year".to_string(), 1969.0),
                ("month".to_string(), 12.0),
                ("day".to_string(), 31.0),
                ("hour".to_string(), 23.0),
                ("min".to_string(), 59.0),
                ("sec".to_string(), 59.0),
                ("wday".to_string(), 4.0),
                ("yday".to_string(), 364.0),
                ("milli".to_string(), 999.0),
            ]
        );
    }

    #[test]
    fn date_formats_the_fields_as_java_renders_them() {
        let mut lua = Lua::new_bare();
        // 86400 * 365 is 1971-01-01T00:00:00Z, a Friday and day zero of its year.
        assert_eq!(
            formatted(&mut lua, "!%Y-%m-%d %H:%M:%S", 86_400.0 * 365.0),
            "1971-01-01 00:00:00"
        );
        assert_eq!(
            formatted(&mut lua, "!%a %A %b %B %h", 86_400.0 * 365.0),
            "Fri Friday Jan January Jan"
        );
        // %w counts from zero where the wday field counts from one, so a Friday is 5 and 6.
        assert_eq!(
            formatted(&mut lua, "!%j %w %y %Y %C %Z", 86_400.0 * 365.0),
            "0 5 71 1971 19 UTC"
        );
        // A single digit day takes three characters, since Kahlua pads before prefixing.
        assert_eq!(formatted(&mut lua, "!%d|%e|%D", 86_400.0 * 365.0), "01| 01|01/01/71");

        // 2008-10-31T08:00:00Z.
        assert_eq!(
            formatted(&mut lua, "!%Y-%m-%d %H:%M:%S", HALLOWEEN),
            "2008-10-31 08:00:00"
        );
        assert_eq!(formatted(&mut lua, "!%a|%A|%b|%B", HALLOWEEN), "Fri|Friday|Oct|October");
        assert_eq!(
            formatted(&mut lua, "!%C|%d|%D|%e|%h", HALLOWEEN),
            "20|31|10/31/8|31|Oct"
        );
        assert_eq!(formatted(&mut lua, "!%j|%m|%M|%S", HALLOWEEN), "304|10|00|00");
        assert_eq!(
            formatted(&mut lua, "!%H|%I|%p|%r|%R", HALLOWEEN),
            "08|08|AM|08:00:00 AM|08:00"
        );
        assert_eq!(formatted(&mut lua, "!%y|%Y|%Z|%w", HALLOWEEN), "8|2008|UTC|5");
        assert_eq!(formatted(&mut lua, "%c", HALLOWEEN), "Fri Oct 31 08:00:00 UTC 2008");

        // Calendar.HOUR counts the twelve-hour clock from zero, so noon is "00" and PM.
        // 2008-01-01T12:04:05Z and 2009-02-13T23:31:30Z.
        assert_eq!(
            formatted(&mut lua, "!%H|%I|%p|%r", 1_199_189_045.0),
            "12|00|PM|00:04:05 PM"
        );
        assert_eq!(
            formatted(&mut lua, "!%H|%I|%p|%r", 1_234_567_890.123),
            "23|11|PM|11:31:30 PM"
        );
        assert_eq!(
            formatted(&mut lua, "!%Y-%m-%d|%j|%y", 1_234_567_890.123),
            "2009-02-13|43|9"
        );
        // 2100 is not a leap year, and its two-digit year is a bare "0".
        assert_eq!(
            formatted(&mut lua, "!%Y-%m-%d|%j|%y|%D|%C", 4_107_542_400.0),
            "2100-03-01|59|0|03/01/0|21"
        );
        // The millisecond before the epoch.
        assert_eq!(
            formatted(&mut lua, "!%Y-%m-%d %H:%M:%S|%j|%I|%p", -0.001),
            "1969-12-31 23:59:59|364|11|PM"
        );
        assert_eq!(formatted(&mut lua, "%c", -1.0), "Wed Dec 31 23:59:59 UTC 1969");
    }

    #[test]
    fn the_week_numbers_follow_kahluas_own_arithmetic() {
        // 2008 starts on a Tuesday, so %U measures from January 5 and %V and %W from January 6:
        // (14183 - 13883) / 7 is 42, (14183 - 13884) / 7 is 42, and %V adds one more week.
        let mut lua = Lua::new_bare();
        assert_eq!(formatted(&mut lua, "!%U|%V|%W", HALLOWEEN), "42|43|42");
        // 2017 starts on a Sunday, which Kahlua's branches send to January 8 whichever week
        // start is asked, leaving a negative difference: (17167 - 17174) / 7 is -1.
        assert_eq!(formatted(&mut lua, "!%U|%V|%W", 1_483_228_800.0), "-1|0|-1");
        // 2018 starts on a Monday: %V and %W measure from January 1 itself.
        assert_eq!(formatted(&mut lua, "!%U|%V|%W", 1_514_764_800.0), "0|1|0");
        // 1971 starts on a Friday, 2015 on a Thursday, 1969 on a Wednesday.
        assert_eq!(formatted(&mut lua, "!%U|%V|%W", 86_400.0 * 365.0), "0|0|0");
        assert_eq!(formatted(&mut lua, "!%U|%V|%W", 1_420_070_400.0), "0|0|0");
        assert_eq!(formatted(&mut lua, "!%U|%V|%W", -1.0), "51|51|51");
    }

    #[test]
    fn unknown_conversions_are_java_nulls_and_a_trailing_percent_is_literal() {
        let mut lua = Lua::new_bare();
        assert_eq!(formatted(&mut lua, "!%q", HALLOWEEN), "null");
        assert_eq!(formatted(&mut lua, "!%%", HALLOWEEN), "null");
        assert_eq!(formatted(&mut lua, "!a%", HALLOWEEN), "a%");
        assert_eq!(formatted(&mut lua, "!%n|", HALLOWEEN), "\n|");
        assert_eq!(formatted(&mut lua, "!xy", HALLOWEEN), "xy");
        // The format is read in UTF-16 units, as Java reads it.
        assert_eq!(formatted(&mut lua, "!\u{e9}\u{1f986}", HALLOWEEN), "\u{e9}\u{1f986}");
    }

    #[test]
    fn a_format_shorter_than_two_characters_fails_as_java_does() {
        let mut lua = Lua::new_bare();
        let short = |lua: &mut Lua, format: &str| {
            let format = Value::Str(lua.heap_mut().intern(format).unwrap());
            failure(lua, "date", &[format, Value::Number(HALLOWEEN)])
        };
        assert_eq!(short(&mut lua, ""), "Index 0 out of bounds for length 0");
        assert_eq!(short(&mut lua, "!"), "Range [1, 3) out of bounds for length 1");
        assert_eq!(short(&mut lua, "%"), "Range [0, 2) out of bounds for length 1");
        assert_eq!(short(&mut lua, "x"), "Range [0, 2) out of bounds for length 1");
        assert_eq!(short(&mut lua, "!x"), "Range [1, 3) out of bounds for length 2");
        // A number argument goes through rawTostring first, and "5" is one character.
        assert_eq!(
            failure(&mut lua, "date", &[Value::Number(5.0), Value::Number(HALLOWEEN)]),
            "Range [0, 2) out of bounds for length 1"
        );
    }

    #[test]
    fn time_and_difftime_agree_with_upstreams_test() {
        // tests/upstream/os.lua:34-39 and its dates, in UTC.
        let mut lua = Lua::new_bare();
        let christmas = time_of(&mut lua, &[("year", 2008.0), ("month", 12.0), ("day", 25.0)]);
        let newyearseve = time_of(&mut lua, &[("year", 2008.0), ("month", 12.0), ("day", 31.0)]);
        assert_eq!(christmas, 1_230_163_200.0);
        assert_eq!(newyearseve, 1_230_681_600.0);
        let difftime = |lua: &mut Lua, later: f64, earlier: f64| match one(
            lua,
            "difftime",
            &[Value::Number(later), Value::Number(earlier)],
        ) {
            Value::Number(difference) => difference,
            other => panic!("os.difftime returned {other:?}"),
        };
        assert!(difftime(&mut lua, christmas, newyearseve) < 0.0);
        assert!(difftime(&mut lua, newyearseve, christmas) > 0.0);
        assert_eq!(difftime(&mut lua, christmas, christmas), 0.0);
        assert_eq!(difftime(&mut lua, newyearseve, christmas), 6.0 * 24.0 * 60.0 * 60.0);

        // The oct25 table of the same test, whose wday and yday it also pins down.
        let oct25 = time_of(
            &mut lua,
            &[
                ("year", 2008.0),
                ("month", 10.0),
                ("day", 25.0),
                ("hour", 2.0),
                ("min", 8.0),
                ("sec", 0.0),
            ],
        );
        assert_eq!(oct25, 1_224_900_480.0);
        let fields = table_date(&mut lua, "*t", oct25);
        for (name, expected) in [
            ("year", 2008.0),
            ("month", 10.0),
            ("day", 25.0),
            ("hour", 2.0),
            ("min", 8.0),
            ("sec", 0.0),
            ("wday", 7.0),
            ("yday", 298.0),
        ] {
            let found = fields.iter().find(|(field, _)| field == name).map(|&(_, value)| value);
            assert_eq!(found, Some(expected), "os.date(\"*t\", os.time(oct25)).{name}");
        }
    }

    #[test]
    fn a_date_table_round_trips_through_time_including_milliseconds() {
        // tests/upstream/os.lua:43: os.time(os.date("*t", nowtime)) == nowtime.
        let mut lua = fixed(1_764_500_000_123);
        let Value::Number(now) = one(&mut lua, "time", &[]) else {
            panic!("os.time returned no number");
        };
        // Java prints 1764500000123 * (1.0 / 1000) as 1.7645000001230001E9: the multiplication
        // Kahlua does is not the division of the same numbers.
        assert_eq!(now, 1_764_500_000.123_000_1);
        assert_ne!(now, 1_764_500_000.123);
        let fields = table_date(&mut lua, "*t", now);
        let fields: Vec<(&str, f64)> = fields.iter().map(|(name, value)| (name.as_str(), *value)).collect();
        assert_eq!(time_of(&mut lua, &fields), now);
    }

    #[test]
    fn out_of_range_fields_roll_over_as_a_lenient_calendar_resolves_them() {
        let mut lua = Lua::new_bare();
        let january2009 = time_of(&mut lua, &[("year", 2009.0), ("month", 1.0), ("day", 1.0)]);
        assert_eq!(
            time_of(&mut lua, &[("year", 2008.0), ("month", 13.0), ("day", 1.0)]),
            january2009
        );
        assert_eq!(
            time_of(&mut lua, &[("year", 2008.0), ("month", 0.0), ("day", 1.0)]),
            time_of(&mut lua, &[("year", 2007.0), ("month", 12.0), ("day", 1.0)])
        );
        // 2008-01-40 is 2008-02-09, and 2008-03-00 is 2008-02-29 in a leap year.
        assert_eq!(
            time_of(&mut lua, &[("year", 2008.0), ("month", 1.0), ("day", 40.0)]),
            time_of(&mut lua, &[("year", 2008.0), ("month", 2.0), ("day", 9.0)])
        );
        assert_eq!(
            time_of(&mut lua, &[("year", 2008.0), ("month", 3.0), ("day", 0.0)]),
            time_of(&mut lua, &[("year", 2008.0), ("month", 2.0), ("day", 29.0)])
        );
        // The fields are read as Java ints, which truncate towards zero.
        assert_eq!(
            time_of(
                &mut lua,
                &[
                    ("year", 2008.9),
                    ("month", 3.9),
                    ("day", 1.9),
                    ("hour", 2.9),
                    ("milli", 5.9)
                ]
            ),
            time_of(
                &mut lua,
                &[
                    ("year", 2008.0),
                    ("month", 3.0),
                    ("day", 1.0),
                    ("hour", 2.0),
                    ("milli", 5.0)
                ]
            )
        );
    }

    #[test]
    fn the_clock_the_state_holds_serves_time_and_date() {
        let mut lua = fixed(1_225_440_000_000);
        assert_eq!(one(&mut lua, "time", &[]), Value::Number(HALLOWEEN));
        let format = Value::Str(lua.heap_mut().intern("!%Y-%m-%d %H:%M:%S").unwrap());
        let Value::Str(now) = one(&mut lua, "date", &[format]) else {
            panic!("os.date returned no string");
        };
        assert_eq!(lua.heap().string(now).to_utf8_lossy(), "2008-10-31 08:00:00");
        let Value::Str(default) = one(&mut lua, "date", &[]) else {
            panic!("os.date returned no string");
        };
        assert_eq!(
            lua.heap().string(default).to_utf8_lossy(),
            "Fri Oct 31 08:00:00 UTC 2008",
            "no arguments means the %c format"
        );

        // A stepping clock advances once per read.
        lua.set_clock(Clock::Fixed {
            start_ms: 2_000,
            step_ms: 500,
        });
        assert_eq!(one(&mut lua, "time", &[]), Value::Number(2.0));
        assert_eq!(one(&mut lua, "time", &[]), Value::Number(2.5));
        assert_eq!(
            lua.clock(),
            Clock::Fixed {
                start_ms: 3_000,
                step_ms: 500
            }
        );
    }

    #[test]
    fn the_arguments_kahlua_rejects_fail_with_its_own_messages() {
        let mut lua = Lua::new_bare();
        assert_eq!(failure(&mut lua, "time", &[Value::Nil]), "missing argument #1to 'time'");
        assert_eq!(
            failure(&mut lua, "time", &[Value::Number(1.0)]),
            java::cast(class::DOUBLE, class::KAHLUA_TABLE)
        );
        // getDateFromTable reads year, month and day with fromDouble, which a missing field makes fail.
        let empty = lua.heap_mut().new_table().unwrap();
        assert_eq!(
            failure(&mut lua, "time", &[Value::Table(empty)]),
            java::from_double_null(crate::Dialect::default())
                .message
                .unwrap_or_default()
        );
        let key = Value::Str(lua.heap_mut().intern("year").unwrap());
        let text = Value::Str(lua.heap_mut().intern("2008").unwrap());
        lua.heap_mut().rawset(empty, key, text).unwrap();
        assert_eq!(
            failure(&mut lua, "time", &[Value::Table(empty)]),
            java::cast(class::STRING, class::DOUBLE),
            "a numeric string is not a Double here"
        );

        assert_eq!(failure(&mut lua, "difftime", &[]), "missing argument #1to 'difftime'");
        assert_eq!(
            failure(&mut lua, "difftime", &[Value::Number(1.0)]),
            "missing argument #2to 'difftime'"
        );
        assert_eq!(
            failure(&mut lua, "difftime", &[Value::Table(empty), Value::Number(1.0)]),
            "bad argument #1 to 'difftime' (double expected, got nil)"
        );
        // difftime coerces numeric strings, as rawTonumber does.
        let one_text = Value::Str(lua.heap_mut().intern("10").unwrap());
        assert_eq!(
            one(&mut lua, "difftime", &[one_text, Value::Number(4.0)]),
            Value::Number(6.0)
        );

        assert_eq!(
            failure(&mut lua, "date", &[Value::Table(empty)]),
            "bad argument #1 to 'date' (string expected, got nil)"
        );
        assert_eq!(failure(&mut lua, "date", &[Value::Nil]), "missing argument #1to 'date'");
        let format = Value::Str(lua.heap_mut().intern("!%Y").unwrap());
        assert_eq!(
            failure(&mut lua, "date", &[format, Value::Table(empty)]),
            "bad argument #2 to 'date' (double expected, got nil)"
        );
    }

    #[test]
    fn seconds_convert_as_javas_casts_do() {
        let mut lua = Lua::new_bare();
        // (long) (t * 1000) truncates towards zero, and NaN casts to zero.
        assert_eq!(formatted(&mut lua, "!%Y|%S", 0.0005), "1970|00");
        assert_eq!(formatted(&mut lua, "!%Y|%S", -0.5), "1969|59");
        assert_eq!(formatted(&mut lua, "!%Y", f64::NAN), "1970");
        // An infinite or huge time saturates to the extremes of a long, far outside the
        // calendar; the port answers for them rather than overflowing.
        assert!(!formatted(&mut lua, "!%Y", f64::INFINITY).is_empty());
        assert!(!formatted(&mut lua, "!%Y", -1e18).is_empty());
    }

    #[test]
    fn the_civil_calendar_agrees_with_dates_worked_out_by_hand() {
        // 1970-01-01 is day zero; 2008-01-01 is 38 years and 9 leap days later.
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(2008, 1, 1), 38 * 365 + 9);
        assert_eq!(days_from_civil(2008, 10, 31), 14_183);
        assert_eq!(days_from_civil(2000, 2, 29), 11_016);
        assert_eq!(days_from_civil(1969, 12, 31), -1);
        assert_eq!(days_from_civil(1, 1, 1), -719_162);
        for day in [-800_000, -719_162, -1, 0, 1, 11_016, 14_183, 800_000] {
            let (year, month, date) = civil_from_days(day);
            assert_eq!(days_from_civil(year, month, date), day, "round trip of day {day}");
        }
        // 1900 is not a leap year and 2000 is.
        assert_eq!(civil_from_days(days_from_civil(1900, 2, 28) + 1), (1900, 3, 1));
        assert_eq!(civil_from_days(days_from_civil(2000, 2, 28) + 1), (2000, 2, 29));
    }

    #[test]
    fn dates_from_the_gregorian_cutover_onwards_are_javas_own() {
        // Java's own answers for os.time, in milliseconds: a GregorianCalendar agrees with the
        // proleptic calendar from 1583, and is two days behind it at 1 AD and 2 BC, where it
        // switches to the Julian calendar. The port keeps one proleptic calendar throughout.
        let mut lua = Lua::new_bare();
        assert_eq!(
            time_of(&mut lua, &[("year", 1583.0), ("month", 1.0), ("day", 1.0)]),
            -12_212_553_600_000.0 * TIME_DIVIDEND_INVERTED
        );
        assert_eq!(
            time_of(&mut lua, &[("year", 1.0), ("month", 1.0), ("day", 1.0)]),
            -62_135_769_600_000.0 * TIME_DIVIDEND_INVERTED + 2.0 * 24.0 * 60.0 * 60.0,
            "two days after Java's Julian answer"
        );
        assert_eq!(
            time_of(&mut lua, &[("year", -1.0), ("month", 1.0), ("day", 1.0)]),
            -62_198_928_000_000.0 * TIME_DIVIDEND_INVERTED + 2.0 * 24.0 * 60.0 * 60.0
        );
    }
}
