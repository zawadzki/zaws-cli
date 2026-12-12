//! Account-wide calendar-month estimates from a single UTC snapshot.

use chrono::{DateTime, Datelike, Duration, Months, Utc};

use crate::cf::Month;
use crate::config::{
    INCLUDED_CPU_MS, INCLUDED_D1_ROWS_READ, INCLUDED_D1_ROWS_WRITTEN, INCLUDED_REQUESTS,
};

pub struct Usage {
    pub label: &'static str,
    pub used: Option<f64>,
    pub included: f64,
    pub forecast: Option<Forecast>,
}

pub struct Forecast {
    pub total: f64,
    pub over: f64,
    pub usd: f64,
}

impl Month {
    /// Keep the query's end fixed even when a refresh fails. Never extrapolate across months.
    fn scale(&self, now: DateTime<Utc>) -> Option<f64> {
        let end = self.observed_at.filter(|_| self.current_at(now))?;
        let start = end
            .date_naive()
            .with_day(1)?
            .and_hms_opt(0, 0, 0)?
            .and_utc();
        let elapsed = end - start;
        if elapsed < Duration::days(1) {
            return None;
        }
        let next = start.checked_add_months(Months::new(1))?;
        Some((next - start).as_seconds_f64() / elapsed.as_seconds_f64())
    }

    pub fn usage(&self, now: DateTime<Utc>) -> [Usage; 4] {
        let scale = self.scale(now);
        // Workers Standard and D1 paid list prices in USD per million units.
        // https://developers.cloudflare.com/workers/platform/pricing/
        // https://developers.cloudflare.com/d1/platform/pricing/
        [
            ("Requests", self.requests, INCLUDED_REQUESTS, 0.30),
            ("CPU ms", self.cpu_ms, INCLUDED_CPU_MS, 0.02),
            ("D1 reads", self.d1_rows_read, INCLUDED_D1_ROWS_READ, 0.001),
            (
                "D1 writes",
                self.d1_rows_written,
                INCLUDED_D1_ROWS_WRITTEN,
                1.00,
            ),
        ]
        .map(|(label, amount, included, rate)| {
            let used = amount.filter(|_| self.current_at(now));
            let forecast = used.zip(scale).map(|(actual, factor)| {
                let total = actual * factor;
                let over = (total - included).max(0.0);
                Forecast {
                    total,
                    over,
                    usd: over / 1e6 * rate,
                }
            });
            Usage {
                label,
                used,
                included,
                forecast,
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn snapshot(end: DateTime<Utc>) -> Month {
        Month {
            observed_at: Some(end),
            requests: Some(1e6),
            ..Month::default()
        }
    }

    #[test]
    fn month_length_and_fractional_days_use_utc() {
        for (year, month, days) in [(2024, 2, 29), (2025, 2, 28), (2026, 4, 30), (2026, 12, 31)] {
            let end = Utc.with_ymd_and_hms(year, month, 2, 12, 0, 0).unwrap();
            let m = snapshot(end);
            let f = m.usage(end);
            let total = f[0].forecast.as_ref().unwrap().total;
            assert!((total - 1e6 * days as f64 / 1.5).abs() < 0.001);
            assert_eq!(m.scale(end), m.scale(end + Duration::days(2)));
        }
    }

    #[test]
    fn waits_one_day_and_rejects_old_or_future_snapshots() {
        let start = Utc.with_ymd_and_hms(2026, 12, 1, 0, 0, 0).unwrap();
        let day = start + Duration::days(1);
        assert!(snapshot(start).scale(day).is_none());
        assert!(snapshot(day - Duration::seconds(1)).scale(day).is_none());
        let m = snapshot(day);
        assert_eq!(m.scale(day), Some(31.0));
        for now in [
            start,
            start + Duration::days(31),
            start + Duration::days(365),
        ] {
            assert!(
                m.usage(now)
                    .iter()
                    .all(|u| u.used.is_none() && u.forecast.is_none())
            );
        }
        assert!(Month::default().scale(day).is_none());
    }

    #[test]
    fn only_units_above_each_allowance_cost_extra() {
        let end = Utc.with_ymd_and_hms(2026, 4, 16, 0, 0, 0).unwrap();
        let month = Month {
            observed_at: Some(end),
            requests: Some(5.5e6),
            cpu_ms: Some(15.5e6),
            d1_rows_read: Some(12500.5e6),
            d1_rows_written: Some(25.5e6),
            d1_storage_bytes: Some(99e9),
        };
        for (metric, cost) in month.usage(end).into_iter().zip([0.30, 0.02, 0.001, 1.0]) {
            let f = metric.forecast.unwrap();
            assert_eq!(f.over, 1e6);
            assert_eq!(f.usd, cost);
        }
        let metrics = snapshot(end).usage(end);
        assert_eq!(metrics[0].forecast.as_ref().unwrap().over, 0.0);
        assert!(metrics[1].forecast.is_none());
    }
}
