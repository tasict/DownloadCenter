use std::fmt;
use std::mem::MaybeUninit;
use std::time::{SystemTime, UNIX_EPOCH};

/// A moment as the clock on the wall shows it, in the time zone of this NAS
/// (`TZ`, else `/etc/localtime`, else UTC).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalTime {
    pub year: i32,
    /// 1 to 12.
    pub month: u32,
    /// 1 to 31.
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    /// 60 in a leap second.
    pub second: u32,
    /// Seconds east of UTC at that moment.
    pub offset: i32,
}

impl LocalTime {
    pub fn now() -> LocalTime {
        SystemTime::now().into()
    }
}

impl From<SystemTime> for LocalTime {
    fn from(t: SystemTime) -> LocalTime {
        let secs = match t.duration_since(UNIX_EPOCH) {
            Ok(d) => i64::try_from(d.as_secs()).unwrap_or(i64::MAX),
            Err(e) => i64::try_from(e.duration().as_secs()).map_or(i64::MIN, |s| -s),
        };
        // The clock of a NAS that has not asked for the time yet can say
        // anything. What the C library cannot express becomes 1970
        #[allow(
            clippy::useless_conversion,
            reason = "the type is narrower on some targets"
        )]
        let secs = secs.try_into().unwrap_or(0);
        let mut tm = MaybeUninit::<libc::tm>::zeroed();
        // SAFETY: both pointers are valid for the call, and localtime_r keeps
        // neither. It takes a lock of its own while it reads the time zone, and
        // nothing in this workspace changes the environment while threads run.
        unsafe { libc::localtime_r(&secs, tm.as_mut_ptr()) };
        // SAFETY: all bytes zero is a valid `tm` (numbers and a pointer), so it
        // is initialized also when the call failed.
        let tm = unsafe { tm.assume_init() };
        LocalTime {
            year: tm.tm_year + 1900,
            month: tm.tm_mon as u32 + 1,
            day: tm.tm_mday.max(1) as u32,
            hour: tm.tm_hour as u32,
            minute: tm.tm_min as u32,
            second: tm.tm_sec as u32,
            #[allow(clippy::unnecessary_cast, reason = "on ARMv7 it is an i32")]
            offset: tm.tm_gmtoff as i32,
        }
    }
}

/// As log lines start: `2026/12/23 14:05:09`.
impl fmt::Display for LocalTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let LocalTime {
            year,
            month,
            day,
            hour,
            minute,
            second,
            ..
        } = self;
        write!(
            f,
            "{year:04}/{month:02}/{day:02} {hour:02}:{minute:02}:{second:02}"
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use std::time::Duration;

    const MOMENTS: [u64; 6] = [
        0,
        1_798_007_422,
        1_774_745_999,
        1_774_746_000,
        1_792_889_999,
        1_792_893_600,
    ];

    /// Prints the moments in the time zone it is started with.
    #[test]
    fn child() {
        for t in MOMENTS {
            let local = LocalTime::from(UNIX_EPOCH + Duration::from_secs(t));
            println!("LOCAL {local} {}", local.offset);
        }
    }

    /// The same as `date` says, in a zone with summer time and one without.
    #[test]
    fn like_date() {
        for zone in [
            "UTC0",
            "CET-1CEST,M3.5.0,M10.5.0/3",
            "<+0530>-5:30",
            "NST3:30NDT,M3.2.0,M11.1.0",
        ] {
            let me = std::env::current_exe().unwrap();
            let out = Command::new(me)
                .args(["--exact", "local_time::tests::child", "--nocapture"])
                .env("TZ", zone)
                .output()
                .unwrap();
            let text = String::from_utf8(out.stdout).unwrap();
            let lines = text
                .lines()
                .filter_map(|l| l.split_once("LOCAL ").map(|(_, l)| l));
            let mut checked = 0;
            for (t, line) in MOMENTS.iter().zip(lines) {
                let date = Command::new("date")
                    .args(["-d", &format!("@{t}"), "+%Y/%m/%d %H:%M:%S %z"])
                    .env("TZ", zone)
                    .output()
                    .unwrap();
                let date = String::from_utf8(date.stdout).unwrap();
                let (stamp, z) = date.trim().rsplit_once(' ').unwrap();
                let n: i32 = z[1..].parse().unwrap();
                let east =
                    (n / 100 * 3600 + n % 100 * 60) * if z.starts_with('-') { -1 } else { 1 };
                assert_eq!(line, format!("{stamp} {east}"), "{zone} {t}");
                checked += 1;
            }
            assert_eq!(checked, MOMENTS.len(), "{zone}: {text}");
        }
    }

    #[test]
    fn strange_clocks() {
        let far = UNIX_EPOCH + Duration::from_secs(1 << 60);
        for t in [far, UNIX_EPOCH - Duration::from_secs(1)] {
            let t = LocalTime::from(t);
            assert!(
                (1..=12).contains(&t.month) && (1..=31).contains(&t.day),
                "{t:?}"
            );
        }
    }
}
