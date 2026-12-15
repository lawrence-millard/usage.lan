use std::fmt::Write;

use usage_core::models::DayPoint;

pub fn daily_csv(agent: &str, days: &[DayPoint]) -> String {
    let mut csv = String::from("date,agent,cost_usd,tokens,sessions\r\n");
    for day in days {
        write_text(&mut csv, &day.date_iso);
        csv.push(',');
        write_text(&mut csv, agent);
        let cost = if day.cost.is_finite() {
            day.cost.to_string()
        } else {
            String::new()
        };
        write!(csv, ",{cost},{},{}\r\n", day.tokens, day.sessions)
            .expect("writing to a String cannot fail");
    }
    csv
}

fn write_text(csv: &mut String, value: &str) {
    csv.push('"');
    // Quoting alone does not prevent spreadsheet formula evaluation.
    if value.starts_with(['\t', '\r', '\n']) || value.trim_start().starts_with(['=', '+', '-', '@'])
    {
        csv.push('\'');
    }
    for c in value.chars() {
        if c == '"' {
            csv.push('"');
        }
        csv.push(c);
    }
    csv.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(date: &str, cost: f64, tokens: u64, sessions: u64) -> DayPoint {
        DayPoint {
            label: String::new(),
            date_iso: date.into(),
            cost,
            tokens,
            sessions,
        }
    }

    #[test]
    fn exports_daily_values_in_order_with_zero_days_and_full_precision() {
        assert_eq!(
            daily_csv(
                "codex",
                &[
                    day("2026-01-01", 0.0, 0, 0),
                    day("2026-01-02", 0.000001, 42, 2),
                ],
            ),
            "date,agent,cost_usd,tokens,sessions\r\n\"2026-01-01\",\"codex\",0,0,0\r\n\"2026-01-02\",\"codex\",0.000001,42,2\r\n"
        );
        assert_eq!(daily_csv("all", &[]), "date,agent,cost_usd,tokens,sessions\r\n");
    }

    #[test]
    fn escapes_csv_text_and_neutralizes_spreadsheet_formulas() {
        let mut text = String::new();
        write_text(&mut text, "a,\"b\"\r\nc");
        assert_eq!(text, "\"a,\"\"b\"\"\r\nc\"");
        for value in [
            "=1+1",
            "+cmd",
            "-cmd",
            "@SUM(A1)",
            "  =1",
            "\tvalue",
            "\rvalue",
            "\nvalue",
        ] {
            let mut escaped = String::new();
            write_text(&mut escaped, value);
            assert!(escaped.starts_with("\"'"), "{value:?}");
        }
        assert_eq!(
            daily_csv("=cmd", &[day("+date", f64::NAN, 1, 1)]),
            "date,agent,cost_usd,tokens,sessions\r\n\"'+date\",\"'=cmd\",,1,1\r\n"
        );
    }
}
