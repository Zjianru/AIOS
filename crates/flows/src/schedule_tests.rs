//! 「到点开」接下来几次：每日、每周、每月、cron、时区、跨日边界，以及算不出来的写法。

use chrono::TimeZone as _;
use chrono_tz::Tz;

use super::*;
use crate::model::{FlowFreq, FlowSchedule};

fn at(zone: &str, year: i32, month: u32, day: u32, hour: u32, minute: u32) -> i64 {
    let zone: Tz = zone.parse().expect("时区");
    zone.with_ymd_and_hms(year, month, day, hour, minute, 0)
        .single()
        .expect("本地时刻")
        .timestamp_millis()
}

fn schedule(
    freq: FlowFreq,
    every: Option<u32>,
    time: &str,
    days: &[u32],
    cron: &str,
    tz: &str,
) -> FlowSchedule {
    FlowSchedule {
        freq,
        every,
        time: time.to_owned(),
        days: days.to_vec(),
        cron: cron.to_owned(),
        tz: tz.to_owned(),
    }
}

#[track_caller]
fn expect_runs(schedule: &FlowSchedule, now_ms: i64, expected: &[(&str, i64)]) {
    let actual: Vec<(String, i64)> = next_runs(schedule, now_ms)
        .expect("要算得出来")
        .into_iter()
        .map(|run| (run.text, run.at))
        .collect();
    let expected: Vec<(String, i64)> = expected
        .iter()
        .map(|(text, at)| ((*text).to_owned(), *at))
        .collect();
    assert_eq!(actual, expected);
}

#[track_caller]
fn expect_problem(schedule: &FlowSchedule, now_ms: i64) -> String {
    next_runs(schedule, now_ms).expect_err("算不出来")
}

#[test]
fn daily_runs_are_the_next_five_days_at_the_same_time() {
    let daily = schedule(FlowFreq::Day, None, "10:00", &[], "", "Asia/Shanghai");
    let now = at("Asia/Shanghai", 2026, 12, 4, 8, 30);
    expect_runs(
        &daily,
        now,
        &[
            ("12-04 周五 10:00", at("Asia/Shanghai", 2026, 12, 4, 10, 0)),
            ("12-05 周六 10:00", at("Asia/Shanghai", 2026, 12, 5, 10, 0)),
            ("12-06 周日 10:00", at("Asia/Shanghai", 2026, 12, 6, 10, 0)),
            ("12-07 周一 10:00", at("Asia/Shanghai", 2026, 12, 7, 10, 0)),
            ("12-08 周二 10:00", at("Asia/Shanghai", 2026, 12, 8, 10, 0)),
        ],
    );
}

#[test]
fn weekly_runs_follow_the_selected_weekdays() {
    let weekly = schedule(FlowFreq::Week, None, "09:00", &[1, 4], "", "Asia/Shanghai");
    let now = at("Asia/Shanghai", 2026, 12, 4, 10, 0);
    expect_runs(
        &weekly,
        now,
        &[
            ("12-07 周一 09:00", at("Asia/Shanghai", 2026, 12, 7, 9, 0)),
            ("12-10 周四 09:00", at("Asia/Shanghai", 2026, 12, 10, 9, 0)),
            ("12-14 周一 09:00", at("Asia/Shanghai", 2026, 12, 14, 9, 0)),
            ("12-17 周四 09:00", at("Asia/Shanghai", 2026, 12, 17, 9, 0)),
            ("12-21 周一 09:00", at("Asia/Shanghai", 2026, 12, 21, 9, 0)),
        ],
    );
}

#[test]
fn monthly_runs_follow_the_selected_days_and_cross_the_year() {
    let monthly = schedule(
        FlowFreq::Month,
        None,
        "10:00",
        &[1, 15],
        "",
        "Asia/Shanghai",
    );
    let now = at("Asia/Shanghai", 2026, 12, 4, 8, 0);
    expect_runs(
        &monthly,
        now,
        &[
            ("12-15 周二 10:00", at("Asia/Shanghai", 2026, 12, 15, 10, 0)),
            ("01-01 周五 10:00", at("Asia/Shanghai", 2027, 1, 1, 10, 0)),
            ("01-15 周五 10:00", at("Asia/Shanghai", 2027, 1, 15, 10, 0)),
            ("02-01 周一 10:00", at("Asia/Shanghai", 2027, 2, 1, 10, 0)),
            ("02-15 周一 10:00", at("Asia/Shanghai", 2027, 2, 15, 10, 0)),
        ],
    );
}

#[test]
fn cron_runs_use_the_expression() {
    let cron = schedule(
        FlowFreq::Cron,
        None,
        "",
        &[],
        "0 9 * * 1-5",
        "Asia/Shanghai",
    );
    let now = at("Asia/Shanghai", 2026, 12, 4, 10, 0);
    expect_runs(
        &cron,
        now,
        &[
            ("12-07 周一 09:00", at("Asia/Shanghai", 2026, 12, 7, 9, 0)),
            ("12-08 周二 09:00", at("Asia/Shanghai", 2026, 12, 8, 9, 0)),
            ("12-09 周三 09:00", at("Asia/Shanghai", 2026, 12, 9, 9, 0)),
            ("12-10 周四 09:00", at("Asia/Shanghai", 2026, 12, 10, 9, 0)),
            ("12-11 周五 09:00", at("Asia/Shanghai", 2026, 12, 11, 9, 0)),
        ],
    );
}

#[test]
fn runs_are_read_in_the_schedule_timezone_not_the_machine_one() {
    let now = at("UTC", 2026, 12, 4, 0, 30);
    let cron = schedule(
        FlowFreq::Cron,
        None,
        "",
        &[],
        "0 9 * * *",
        "America/New_York",
    );
    expect_runs(
        &cron,
        now,
        &[
            ("12-04 周五 09:00", at("UTC", 2026, 12, 4, 14, 0)),
            ("12-05 周六 09:00", at("UTC", 2026, 12, 5, 14, 0)),
            ("12-06 周日 09:00", at("UTC", 2026, 12, 6, 14, 0)),
            ("12-07 周一 09:00", at("UTC", 2026, 12, 7, 14, 0)),
            ("12-08 周二 09:00", at("UTC", 2026, 12, 8, 14, 0)),
        ],
    );
    let cron = schedule(FlowFreq::Cron, None, "", &[], "0 9 * * *", "Asia/Shanghai");
    expect_runs(
        &cron,
        now,
        &[
            ("12-04 周五 09:00", at("UTC", 2026, 12, 4, 1, 0)),
            ("12-05 周六 09:00", at("UTC", 2026, 12, 5, 1, 0)),
            ("12-06 周日 09:00", at("UTC", 2026, 12, 6, 1, 0)),
            ("12-07 周一 09:00", at("UTC", 2026, 12, 7, 1, 0)),
            ("12-08 周二 09:00", at("UTC", 2026, 12, 8, 1, 0)),
        ],
    );
}

#[test]
fn hourly_runs_cross_midnight() {
    let hourly = schedule(FlowFreq::Hour, Some(3), "22:30", &[], "", "Asia/Shanghai");
    let now = at("Asia/Shanghai", 2026, 12, 4, 23, 0);
    expect_runs(
        &hourly,
        now,
        &[
            ("12-05 周六 01:30", at("Asia/Shanghai", 2026, 12, 5, 1, 30)),
            ("12-05 周六 04:30", at("Asia/Shanghai", 2026, 12, 5, 4, 30)),
            ("12-05 周六 07:30", at("Asia/Shanghai", 2026, 12, 5, 7, 30)),
            ("12-05 周六 10:30", at("Asia/Shanghai", 2026, 12, 5, 10, 30)),
            ("12-05 周六 13:30", at("Asia/Shanghai", 2026, 12, 5, 13, 30)),
        ],
    );
}

#[test]
fn hourly_runs_start_from_the_given_hour() {
    let hourly = schedule(FlowFreq::Hour, Some(2), "09:30", &[], "", "Asia/Shanghai");
    let now = at("Asia/Shanghai", 2026, 12, 4, 10, 0);
    expect_runs(
        &hourly,
        now,
        &[
            ("12-04 周五 11:30", at("Asia/Shanghai", 2026, 12, 4, 11, 30)),
            ("12-04 周五 13:30", at("Asia/Shanghai", 2026, 12, 4, 13, 30)),
            ("12-04 周五 15:30", at("Asia/Shanghai", 2026, 12, 4, 15, 30)),
            ("12-04 周五 17:30", at("Asia/Shanghai", 2026, 12, 4, 17, 30)),
            ("12-04 周五 19:30", at("Asia/Shanghai", 2026, 12, 4, 19, 30)),
        ],
    );
}

#[test]
fn a_missing_wall_time_in_a_dst_gap_is_skipped() {
    let daily = schedule(FlowFreq::Day, None, "02:30", &[], "", "America/New_York");
    let now = at("America/New_York", 2027, 3, 13, 12, 0);
    expect_runs(
        &daily,
        now,
        &[
            (
                "03-15 周一 02:30",
                at("America/New_York", 2027, 3, 15, 2, 30),
            ),
            (
                "03-16 周二 02:30",
                at("America/New_York", 2027, 3, 16, 2, 30),
            ),
            (
                "03-17 周三 02:30",
                at("America/New_York", 2027, 3, 17, 2, 30),
            ),
            (
                "03-18 周四 02:30",
                at("America/New_York", 2027, 3, 18, 2, 30),
            ),
            (
                "03-19 周五 02:30",
                at("America/New_York", 2027, 3, 19, 2, 30),
            ),
        ],
    );
}

#[test]
fn empty_cron_is_a_problem_instead_of_invented_runs() {
    let cron = schedule(FlowFreq::Cron, None, "", &[], "  ", "Asia/Shanghai");
    let now = at("Asia/Shanghai", 2026, 12, 4, 10, 0);
    let problem = expect_problem(&cron, now);
    assert!(problem.contains("cron"), "{problem}");
}

#[test]
fn broken_cron_is_a_problem_instead_of_invented_runs() {
    let now = at("Asia/Shanghai", 2026, 12, 4, 10, 0);
    for expression in ["61 * * * *", "not a cron", "0 0 30 2 *"] {
        let cron = schedule(FlowFreq::Cron, None, "", &[], expression, "Asia/Shanghai");
        let problem = expect_problem(&cron, now);
        assert!(!problem.is_empty(), "{expression}");
    }
}

#[test]
fn missing_time_and_unknown_timezone_are_problems() {
    let now = at("Asia/Shanghai", 2026, 12, 4, 10, 0);
    let no_time = schedule(FlowFreq::Day, None, "", &[], "", "Asia/Shanghai");
    assert!(expect_problem(&no_time, now).contains("时刻"));
    let no_zone = schedule(FlowFreq::Day, None, "10:00", &[], "", "");
    assert!(expect_problem(&no_zone, now).contains("时区"));
    let unknown_zone = schedule(FlowFreq::Day, None, "10:00", &[], "", "Mars/Olympus");
    assert!(expect_problem(&unknown_zone, now).contains("时区"));
}
