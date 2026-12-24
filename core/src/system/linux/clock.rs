//! Local time.

/// A moment in local time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Local {
    pub year: i32,
    /// 1–12.
    pub month: u32,
    pub day: u32,
    /// Days since 1 January.
    pub year_day: i32,
    /// Days since Sunday.
    pub weekday: usize,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
}
/// `secs` since 1970 in local time; None: the system can't say.
pub fn local(secs: u64) -> Option<Local> {
    let time = libc::time_t::try_from(secs).ok()?;
    // SAFETY: localtime_r fills the zeroed tm it is given and touches nothing else.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&time, &mut tm) }.is_null() {
        return None;
    }
    Some(Local {
        year: tm.tm_year + 1900,
        month: tm.tm_mon as u32 + 1,
        day: tm.tm_mday as u32,
        year_day: tm.tm_yday,
        weekday: tm.tm_wday.clamp(0, 6) as usize,
        hour: tm.tm_hour as u32,
        minute: tm.tm_min as u32,
        second: tm.tm_sec as u32,
    })
}
