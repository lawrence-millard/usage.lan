use std::collections::BTreeMap;

use chrono::{DateTime, Days, Duration, Local, NaiveDate};
use usage_core::models::*;

const MAX_WINDOW_DAYS: i64 = 3660;

pub fn build_report(
    records: &[UsageRecord],
    sources: Vec<SourceStatus>,
    agent: &str,
    days: i64,
    now: DateTime<Local>,
) -> UsageReport {
    let days = days.min(MAX_WINDOW_DAYS);
    let today = now.date_naive();
    let filtered: Vec<&UsageRecord> = records
        .iter()
        .filter(|r| agent == "all" || r.agent == agent)
        .collect();

    let mut agents: Vec<String> = records.iter().map(|r| r.agent.clone()).collect();
    agents.sort();
    agents.dedup();

    // ---- window ----
    // Keep the raw matching count, but only aggregate valid, non-future records.
    let eligible: Vec<(&UsageRecord, NaiveDate)> = filtered
        .iter()
        .copied()
        .filter(|r| r.ts_ms <= now.timestamp_millis())
        .filter_map(|r| local_date(r.ts_ms).map(|date| (r, date)))
        .collect();
    let window_start = (days > 0).then(|| days_ago(today, (days - 1) as u64));
    let window_records: Vec<&UsageRecord> = eligible
        .iter()
        .filter(|(_, date)| window_start.is_none_or(|start| *date >= start))
        .map(|(rec, _)| *rec)
        .collect();

    let window = sum_of(window_records.iter().copied());

    // ---- day buckets ----
    let mut bucket_map: BTreeMap<String, (String, PeriodStats)> = BTreeMap::new();
    for rec in &window_records {
        let Some(date) = local_date(rec.ts_ms) else {
            continue;
        };
        let key = day_key(&date);
        let entry = bucket_map
            .entry(key.clone())
            .or_insert_with(|| (day_label(&date), PeriodStats::default()));
        add_stats(&mut entry.1, rec);
    }

    let by_day = if days > 0 {
        let mut out = Vec::new();
        for i in (0..days).rev() {
            let Some(d) = today.checked_sub_days(Days::new(i as u64)) else {
                continue;
            };
            let key = d.format("%Y-%m-%d").to_string();
            let label = d.format("%b %d").to_string();
            let stats = bucket_map
                .get(&key)
                .map(|(_, s)| s.clone())
                .unwrap_or_default();
            out.push(DayPoint {
                label,
                date_iso: key,
                cost: stats.cost,
                tokens: stats.tokens,
                sessions: stats.sessions,
            });
        }
        out
    } else {
        bucket_map
            .into_iter()
            .map(|(date_iso, (label, s))| DayPoint {
                label,
                date_iso,
                cost: s.cost,
                tokens: s.tokens,
                sessions: s.sessions,
            })
            .collect()
    };

    // ---- periods ----
    let mut periods = PeriodTotals::default();
    let yesterday = today.pred_opt();
    let last7_start = days_ago(today, 6);
    let last30_start = days_ago(today, 29);
    for (rec, date) in &eligible {
        if *date == today {
            add_stats(&mut periods.today, rec);
        }
        if Some(*date) == yesterday {
            add_stats(&mut periods.yesterday, rec);
        }
        if *date >= last7_start {
            add_stats(&mut periods.last7, rec);
        }
        if *date >= last30_start {
            add_stats(&mut periods.last30, rec);
        }
        add_stats(&mut periods.all, rec);
    }

    // ---- providers ----
    let total_cost = if window.cost > 0.0 { window.cost } else { 1.0 };
    let total_tokens = if window.tokens > 0 { window.tokens } else { 1 };
    let provider_names = [
        ("opencode", "OpenCode"),
        ("codex", "Codex"),
        ("cursor", "Cursor"),
    ];
    let mut providers = Vec::new();
    for (id, name) in provider_names {
        if agent != "all" && agent != id {
            continue;
        }
        let stats = sum_of(window_records.iter().copied().filter(|r| r.agent == id));
        providers.push(ProviderSummary {
            id: id.into(),
            name: name.into(),
            cost: stats.cost,
            tokens: stats.tokens,
            sessions: stats.sessions,
            pct_cost: stats.cost / total_cost,
            pct_tokens: stats.tokens as f64 / total_tokens as f64,
        });
    }

    // ---- by model ----
    let mut model_map: BTreeMap<(String, String), PeriodStats> = BTreeMap::new();
    for rec in &window_records {
        let key = (rec.model.clone(), rec.provider.clone());
        add_stats(model_map.entry(key).or_default(), rec);
    }
    let mut by_model: Vec<ModelRow> = model_map
        .into_iter()
        .map(|((model, provider), s)| ModelRow {
            model,
            provider,
            cost: s.cost,
            tokens: s.tokens,
            sessions: s.sessions,
            pct_cost: s.cost / total_cost,
            pct_tokens: s.tokens as f64 / total_tokens as f64,
        })
        .collect();
    by_model.sort_by(|a, b| {
        b.cost
            .partial_cmp(&a.cost)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    // ---- by agent (sub-agents) ----
    let mut agent_map: BTreeMap<String, PeriodStats> = BTreeMap::new();
    for rec in &window_records {
        let name = row_agent(rec);
        add_stats(agent_map.entry(name).or_default(), rec);
    }
    let mut by_agent: Vec<AgentRow> = agent_map
        .into_iter()
        .map(|(agent, s)| AgentRow {
            agent,
            cost: s.cost,
            tokens: s.tokens,
            sessions: s.sessions,
            pct_cost: s.cost / total_cost,
        })
        .collect();
    by_agent.sort_by(|a, b| {
        b.cost
            .partial_cmp(&a.cost)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    // ---- by project ----
    let mut project_map: BTreeMap<String, PeriodStats> = BTreeMap::new();
    for rec in &window_records {
        if rec.project.is_empty() {
            continue;
        }
        add_stats(project_map.entry(rec.project.clone()).or_default(), rec);
    }
    let mut by_project: Vec<ProjectRow> = project_map
        .into_iter()
        .map(|(project, s)| ProjectRow {
            project,
            cost: s.cost,
            tokens: s.tokens,
            sessions: s.sessions,
            pct_cost: s.cost / total_cost,
        })
        .collect();
    by_project.sort_by(|a, b| {
        b.cost
            .partial_cmp(&a.cost)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    UsageReport {
        agent: agent.into(),
        days,
        generated_at_ms: now.timestamp_millis(),
        window,
        periods,
        providers,
        by_model,
        by_agent,
        by_project,
        by_day,
        agents,
        sources,
        record_count: filtered.len() as u64,
    }
}

fn row_agent(rec: &UsageRecord) -> String {
    if rec.sub_agent.is_empty() {
        rec.agent.clone()
    } else {
        rec.sub_agent.clone()
    }
}

fn local_date(ts_ms: i64) -> Option<NaiveDate> {
    let utc = DateTime::from_timestamp_millis(ts_ms)?;
    let local = utc.with_timezone(&Local);
    // Avoid naive_local's panic if the local offset crosses chrono's date limits.
    utc.naive_utc()
        .checked_add_signed(Duration::seconds(local.offset().local_minus_utc().into()))
        .map(|dt| dt.date())
}

fn days_ago(today: NaiveDate, days: u64) -> NaiveDate {
    today
        .checked_sub_days(Days::new(days))
        .unwrap_or(NaiveDate::MIN)
}

fn day_key(date: &NaiveDate) -> String {
    date.format("%Y-%m-%d").to_string()
}

fn day_label(date: &NaiveDate) -> String {
    date.format("%b %d").to_string()
}

fn sum_of<'a>(recs: impl Iterator<Item = &'a UsageRecord>) -> PeriodStats {
    let mut s = PeriodStats::default();
    for r in recs {
        add_stats(&mut s, r);
    }
    s
}

fn add_stats(s: &mut PeriodStats, r: &UsageRecord) {
    s.cost = (s.cost + r.cost).clamp(-f64::MAX, f64::MAX);
    s.tokens = s.tokens.saturating_add(r.tokens());
    s.sessions = s.sessions.saturating_add(r.sessions);
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn at(year: i32, month: u32, day: u32, hour: u32, minute: u32) -> DateTime<Local> {
        // Some zones skip midnight; use the first valid hour on that date.
        (hour..24)
            .find_map(|h| {
                Local
                    .with_ymd_and_hms(year, month, day, h, minute, 0)
                    .earliest()
            })
            .expect("fixture local date exists")
    }

    fn record(ts_ms: i64, agent: &str) -> UsageRecord {
        UsageRecord {
            agent: agent.into(),
            sub_agent: "helper".into(),
            model: "fixture-model".into(),
            provider: "fixture-provider".into(),
            ts_ms,
            tokens_input: 2,
            tokens_output: 3,
            tokens_reasoning: 0,
            tokens_cache_read: 0,
            tokens_cache_write: 0,
            cost: 1.0,
            project: "/fixture".into(),
            title: String::new(),
            sessions: 1,
        }
    }

    fn assert_buckets_match(report: &UsageReport) {
        assert_eq!(
            report.window.cost,
            report.by_day.iter().map(|d| d.cost).sum::<f64>()
        );
        assert_eq!(
            report.window.tokens,
            report
                .by_day
                .iter()
                .fold(0_u64, |sum, d| sum.saturating_add(d.tokens))
        );
        assert_eq!(
            report.window.sessions,
            report
                .by_day
                .iter()
                .fold(0_u64, |sum, d| sum.saturating_add(d.sessions))
        );
    }

    #[test]
    fn window_includes_whole_calendar_days_not_trailing_hours() {
        let now = at(2026, 1, 15, 12, 0);
        let records = [
            record(at(2026, 1, 8, 23, 59).timestamp_millis(), "codex"),
            record(at(2026, 1, 9, 0, 0).timestamp_millis(), "codex"),
            record(at(2026, 1, 14, 13, 0).timestamp_millis(), "codex"),
            record(at(2026, 1, 15, 0, 0).timestamp_millis(), "codex"),
            record(now.timestamp_millis(), "codex"),
        ];
        let one = build_report(&records, vec![], "all", 1, now);
        assert_eq!(one.window.sessions, 2);
        assert_eq!(one.by_day.len(), 1);
        assert_eq!(one.by_day[0].date_iso, "2026-01-15");
        assert_buckets_match(&one);

        let seven = build_report(&records, vec![], "all", 7, now);
        assert_eq!(seven.window.sessions, 4);
        assert_eq!(seven.by_day.len(), 7);
        assert_eq!(seven.by_day[0].date_iso, "2026-01-09");
        assert_eq!(seven.by_day[1].sessions, 0);
        assert_eq!(seven.periods.today.sessions, 2);
        assert_eq!(seven.periods.yesterday.sessions, 1);
        assert_eq!(seven.periods.last7.sessions, seven.window.sessions);
        assert_buckets_match(&seven);
    }

    #[test]
    fn periods_and_all_time_exclude_future_and_invalid_timestamps() {
        let now = at(2026, 1, 15, 12, 0);
        let records = [
            record(at(2025, 12, 16, 23, 59).timestamp_millis(), "codex"),
            record(at(2025, 12, 17, 0, 0).timestamp_millis(), "codex"),
            record(now.timestamp_millis(), "codex"),
            record(now.timestamp_millis() + 1, "codex"),
            record(at(2026, 1, 16, 0, 0).timestamp_millis(), "codex"),
            record(i64::MAX, "codex"),
            record(i64::MIN, "codex"),
        ];
        let all = build_report(&records, vec![], "all", -1, now);
        assert_eq!(all.window.sessions, 3);
        assert_eq!(all.periods.all.sessions, 3);
        assert_eq!(all.periods.today.sessions, 1);
        assert_eq!(all.periods.last7.sessions, 1);
        assert_eq!(all.periods.last30.sessions, 2);
        assert_eq!(all.record_count, 7);
        assert_eq!(all.by_day.len(), 3);
        assert_buckets_match(&all);
        let thirty = build_report(&records, vec![], "all", 30, now);
        assert_eq!(thirty.window.sessions, thirty.periods.last30.sessions);
        assert_eq!(thirty.by_day[0].date_iso, "2025-12-17");
        assert_buckets_match(&thirty);
    }

    #[test]
    fn filters_apply_to_every_summary_but_not_the_available_agents() {
        let now = at(2026, 1, 15, 12, 0);
        let records = [
            record(now.timestamp_millis(), "codex"),
            record(now.timestamp_millis(), "cursor"),
            record(i64::MAX, "codex"),
        ];
        let report = build_report(&records, vec![], "codex", 7, now);
        assert_eq!(report.record_count, 2);
        assert_eq!(report.agents, vec!["codex", "cursor"]);
        assert_eq!(report.window.sessions, 1);
        assert_eq!(report.periods.all.sessions, 1);
        assert_eq!(report.providers.len(), 1);
        assert_eq!(report.providers[0].id, "codex");
        assert_eq!(report.providers[0].tokens, report.window.tokens);
        assert_eq!(report.by_model[0].tokens, report.window.tokens);
        assert_eq!(report.by_agent[0].tokens, report.window.tokens);
        assert_eq!(report.by_project[0].tokens, report.window.tokens);
        assert_buckets_match(&report);

        let empty = build_report(&records, vec![], "opencode", 7, now);
        assert_eq!(empty.record_count, 0);
        assert_eq!(empty.window.sessions, 0);
        assert_eq!(empty.periods.all.sessions, 0);
        assert!(empty.by_model.is_empty());
        assert_buckets_match(&empty);
    }

    #[test]
    fn calendar_dates_span_spring_and_fall_clock_changes() {
        // Also run with TZ=America/New_York to exercise 23- and 25-hour days.
        for (month, today, yesterday, previous) in [(3, 11, 10, 9), (11, 4, 3, 2)] {
            let now = at(2024, month, today, 12, 0);
            let records = [
                record(
                    at(2024, month, previous, 23, 59).timestamp_millis(),
                    "codex",
                ),
                record(at(2024, month, yesterday, 0, 0).timestamp_millis(), "codex"),
                record(at(2024, month, today, 0, 0).timestamp_millis(), "codex"),
            ];
            let report = build_report(&records, vec![], "all", 2, now);
            assert_eq!(report.window.sessions, 2);
            assert_eq!(report.periods.today.sessions, 1);
            assert_eq!(report.periods.yesterday.sessions, 1);
            assert_eq!(report.by_day.len(), 2);
            assert_buckets_match(&report);
        }
    }

    #[test]
    fn huge_windows_and_date_limits_are_checked() {
        let now = at(2026, 1, 15, 12, 0);
        let report = build_report(&[], vec![], "all", i64::MAX, now);
        assert_eq!(report.days, MAX_WINDOW_DAYS);
        assert_eq!(report.by_day.len(), MAX_WINDOW_DAYS as usize);
        assert_eq!(days_ago(NaiveDate::MIN, 1), NaiveDate::MIN);
        assert_eq!(days_ago(NaiveDate::MAX, u64::MAX), NaiveDate::MIN);
        assert_eq!(local_date(i64::MIN), None);
        assert_eq!(local_date(i64::MAX), None);
    }

    #[test]
    fn aggregate_totals_saturate_instead_of_overflowing() {
        let now = at(2026, 1, 15, 12, 0);
        let mut huge = record(now.timestamp_millis(), "codex");
        huge.tokens_input = u64::MAX;
        huge.sessions = u64::MAX;
        huge.cost = f64::MAX;
        let report = build_report(&[huge.clone(), huge], vec![], "all", 1, now);
        assert_eq!(report.window.tokens, u64::MAX);
        assert_eq!(report.window.sessions, u64::MAX);
        assert_eq!(report.window.cost, f64::MAX);
        assert_eq!(report.periods.all.tokens, u64::MAX);
        assert_eq!(report.providers[1].tokens, u64::MAX);
        assert_eq!(report.by_model[0].tokens, u64::MAX);
        assert_eq!(report.by_agent[0].sessions, u64::MAX);
        assert_eq!(report.by_project[0].cost, f64::MAX);
        assert_buckets_match(&report);
    }
}
