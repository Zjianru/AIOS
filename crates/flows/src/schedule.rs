//! 起点的「到点开」：把一份 FlowSchedule 解释成接下来 5 次。
//!
//! 页面只显示这里算好的时刻和写法；频率、时刻、cron 都在这一处解释。
//! 时区照 schedule 的 IANA 名字；cron 交给 croner，不自己写表达式解析。

use chrono::{DateTime, Datelike as _, Days, Duration, NaiveDate, TimeZone as _, Timelike as _};
use chrono_tz::Tz;
use croner::{Cron, CronError};

use crate::model::{FlowFreq, FlowSchedule};

/// 页面上「接下来 5 次」的条数。
pub const NEXT_RUNS: usize = 5;
/// 按天往后找的上限；正常的每日/每周/每月都在几十天内找齐。
const CALENDAR_SEARCH_DAYS: u32 = 800;
const WEEKDAY_TEXT: [&str; 7] = ["日", "一", "二", "三", "四", "五", "六"];

/// 一次到点开：时间线上的时刻和按起点时区写好的显示。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NextRun {
    /// 时刻（毫秒，UTC 时间线）。
    pub at: i64,
    /// 起点时区里的写法，例如「12-04 周五 09:00」；页面照抄。
    pub text: String,
}

/// 从 now 往后算接下来 5 次；算不出来时给出原因，不编时刻。
pub fn next_runs(schedule: &FlowSchedule, now_ms: i64) -> Result<Vec<NextRun>, String> {
    let zone = timezone(&schedule.tz)?;
    let now = zone
        .timestamp_millis_opt(now_ms)
        .single()
        .ok_or_else(|| "现在这个时刻不在时区范围内".to_owned())?;
    let times = if schedule.freq == FlowFreq::Cron {
        cron_runs(schedule, &now)?
    } else {
        let (hour, minute) = parse_time(&schedule.time)?;
        match schedule.freq {
            FlowFreq::Hour => hourly_runs(schedule, &now, hour, minute)?,
            FlowFreq::Day => calendar_runs(&now, hour, minute, |_| true)?,
            FlowFreq::Week => {
                let days = weekdays(schedule)?;
                calendar_runs(&now, hour, minute, |date| {
                    days.contains(&date.weekday().num_days_from_sunday())
                })?
            }
            FlowFreq::Month => {
                let days = month_days(schedule)?;
                calendar_runs(&now, hour, minute, |date| days.contains(&date.day()))?
            }
            FlowFreq::Cron => unreachable!("cron 在上面单独算"),
        }
    };
    Ok(times
        .into_iter()
        .map(|time| NextRun {
            at: time.timestamp_millis(),
            text: text(&time),
        })
        .collect())
}

fn cron_runs(schedule: &FlowSchedule, now: &DateTime<Tz>) -> Result<Vec<DateTime<Tz>>, String> {
    let expression = schedule.cron.trim();
    if expression.is_empty() {
        return Err("没写 cron".to_owned());
    }
    let cron: Cron = expression.parse().map_err(|_| "cron 写不对".to_owned())?;
    let mut runs = Vec::with_capacity(NEXT_RUNS);
    let mut from = *now;
    while runs.len() < NEXT_RUNS {
        match cron.find_next_occurrence(&from, false) {
            Ok(found) => {
                runs.push(found);
                from = found;
            }
            Err(CronError::TimeSearchLimitExceeded) => {
                return Err("这个 cron 往后没有下一次".to_owned());
            }
            Err(_) => return Err("cron 写不对".to_owned()),
        }
    }
    Ok(runs)
}

fn hourly_runs(
    schedule: &FlowSchedule,
    now: &DateTime<Tz>,
    hour: u32,
    minute: u32,
) -> Result<Vec<DateTime<Tz>>, String> {
    let step = i64::from(schedule.every.unwrap_or(1).max(1));
    let mut time = hour_anchor(now, hour, minute)?;
    if time <= *now {
        let elapsed = (*now - time).num_seconds();
        let steps = elapsed / (step * 3600) + 1;
        time = time
            .checked_add_signed(Duration::hours(steps * step))
            .ok_or_else(|| "时间算过头了".to_owned())?;
    }
    let mut runs = Vec::with_capacity(NEXT_RUNS);
    for _ in 0..NEXT_RUNS {
        runs.push(time);
        time = time
            .checked_add_signed(Duration::hours(step))
            .ok_or_else(|| "时间算过头了".to_owned())?;
    }
    Ok(runs)
}

/// 今天这个时刻已经过了就从今天算，没过就从今天这个时刻算；夏令时缺的那天退回前一天再按小时走。
fn hour_anchor(now: &DateTime<Tz>, hour: u32, minute: u32) -> Result<DateTime<Tz>, String> {
    let zone = now.timezone();
    let today = now.date_naive();
    for back in 0..=2 {
        let date = today
            .checked_sub_days(Days::new(back))
            .ok_or_else(|| "日子走到头了".to_owned())?;
        if let Some(time) = local_time(zone, date, hour, minute) {
            return Ok(time);
        }
    }
    Err("这个时刻在时区里对不上".to_owned())
}

fn calendar_runs(
    now: &DateTime<Tz>,
    hour: u32,
    minute: u32,
    matches: impl Fn(NaiveDate) -> bool,
) -> Result<Vec<DateTime<Tz>>, String> {
    let mut runs = Vec::with_capacity(NEXT_RUNS);
    let mut date = now.date_naive();
    for _ in 0..CALENDAR_SEARCH_DAYS {
        if matches(date)
            && let Some(time) = local_time(now.timezone(), date, hour, minute)
            && time > *now
        {
            runs.push(time);
            if runs.len() == NEXT_RUNS {
                return Ok(runs);
            }
        }
        date = date.succ_opt().ok_or_else(|| "日子走到头了".to_owned())?;
    }
    Err("往后两年对不上时刻".to_owned())
}

/// 本地时刻；夏令时缺的那个时刻没有，重复的那个取前一次。
fn local_time(zone: Tz, date: NaiveDate, hour: u32, minute: u32) -> Option<DateTime<Tz>> {
    zone.with_ymd_and_hms(date.year(), date.month(), date.day(), hour, minute, 0)
        .earliest()
}

fn weekdays(schedule: &FlowSchedule) -> Result<Vec<u32>, String> {
    let days = if schedule.days.is_empty() {
        vec![1]
    } else {
        schedule.days.clone()
    };
    if let Some(day) = days.iter().find(|day| **day > 6) {
        return Err(format!("星期写错了：{day}"));
    }
    Ok(days)
}

fn month_days(schedule: &FlowSchedule) -> Result<Vec<u32>, String> {
    let days = if schedule.days.is_empty() {
        vec![1]
    } else {
        schedule.days.clone()
    };
    if let Some(day) = days.iter().find(|day| **day == 0 || **day > 31) {
        return Err(format!("几号写错了：{day}"));
    }
    Ok(days)
}

fn parse_time(raw: &str) -> Result<(u32, u32), String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("没写时刻".to_owned());
    }
    let Some((hour, minute)) = raw.split_once(':') else {
        return Err("时刻写法读不出来".to_owned());
    };
    let hour: u32 = hour.parse().map_err(|_| "时刻写法读不出来".to_owned())?;
    let minute: u32 = minute.parse().map_err(|_| "时刻写法读不出来".to_owned())?;
    if hour > 23 || minute > 59 {
        return Err("时刻写法读不出来".to_owned());
    }
    Ok((hour, minute))
}

fn timezone(raw: &str) -> Result<Tz, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("没写时区".to_owned());
    }
    raw.parse().map_err(|_| format!("时区不认识：{raw}"))
}

fn text(time: &DateTime<Tz>) -> String {
    let weekday = WEEKDAY_TEXT[time.weekday().num_days_from_sunday() as usize];
    format!(
        "{:02}-{:02} 周{weekday} {:02}:{:02}",
        time.month(),
        time.day(),
        time.hour(),
        time.minute()
    )
}
