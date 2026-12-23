//! Number formatting shared by the page, the tooltips and the tables.

/// Bytes per GiB.
pub const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

pub fn gib(bytes: u64) -> f64 {
    bytes as f64 / GIB
}

/// Formats with `decimals` places and a thousands separator, or "n/a" for
/// `None`. Matches the axis labels, so "3,000" reads the same everywhere.
pub fn num(v: Option<f64>, decimals: usize) -> String {
    let Some(v) = v.filter(|v| v.is_finite()) else {
        return "n/a".to_owned();
    };
    let digits = format!("{:.decimals$}", v.abs());
    let (int, frac) = digits.split_once('.').unwrap_or((&digits, ""));
    let mut out = String::new();
    // Rounds to zero: no minus sign.
    if v < 0.0 && digits.bytes().any(|b| (b'1'..=b'9').contains(&b)) {
        out.push('-');
    }
    for (i, c) in int.chars().enumerate() {
        if i > 0 && (int.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    if !frac.is_empty() {
        out.push('.');
        out.push_str(frac);
    }
    out
}

/// Watts: one decimal below 100 W, none above.
pub fn watts(v: f64) -> String {
    if v < 100.0 {
        format!("{v:.1}")
    } else {
        format!("{v:.0}")
    }
}

/// Bus throughput: NVML reports `KB/s`; shown in `MB/s`.
pub fn mb_s(kb_s: u32) -> f64 {
    f64::from(kb_s) / 1000.0
}

/// A relative time label for an axis tick or table row, e.g. "-5 min", "-30 s", "now".
pub fn ago(ms: u64) -> String {
    let s = ms / 1000;
    if s == 0 {
        "now".to_owned()
    } else if s.is_multiple_of(60) {
        format!("-{} min", s / 60)
    } else {
        format!("-{s} s")
    }
}

/// A duration label for notes, e.g. "2 s", "1.5 s", "2 min".
pub fn span_label(ms: u64) -> String {
    if ms >= 60_000 && ms.is_multiple_of(60_000) {
        format!("{} min", ms / 60_000)
    } else if ms.is_multiple_of(1000) {
        format!("{} s", ms / 1000)
    } else {
        format!("{:.1} s", ms as f64 / 1000.0)
    }
}

/// Picks a "nice" axis maximum and step for `max`, with at most `ticks + 1`
/// divisions: the lowest such top wins, then the division count nearest `ticks`.
pub fn nice_scale(max: f64, ticks: u32) -> (f64, f64) {
    let max = if max.is_finite() && max > 0.0 {
        max
    } else {
        1.0
    };
    let limit = f64::from(ticks.max(1) + 1);
    let mag = 10f64.powf((max / f64::from(ticks.max(1))).log10().floor());
    let target = f64::from(ticks.max(1));
    let mut best = (f64::INFINITY, 0.0, f64::INFINITY);
    for m in [1.0, 2.0, 2.5, 5.0, 10.0, 20.0, 25.0, 50.0] {
        let step = m * mag;
        let n = (max / step - 1e-9).ceil().max(1.0);
        if n > limit {
            continue;
        }
        let top = n * step;
        let closer = (n - target).abs() < (best.2 - target).abs();
        if top < best.0 - 1e-9 || ((top - best.0).abs() < 1e-9 && closer) {
            best = (top, step, n);
        }
    }
    (best.0, best.1)
}

/// Axis tick label: integers in full with a thousands separator, else one decimal.
pub fn tick(v: f64) -> String {
    if (v - v.round()).abs() < 1e-9 {
        thousands(v.round() as i64)
    } else {
        format!("{v:.1}")
    }
}

pub fn thousands(n: i64) -> String {
    let s = n.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    if n < 0 { format!("-{out}") } else { out }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nice_scales() {
        assert_eq!(nice_scale(100.0, 4), (100.0, 25.0));
        assert_eq!(nice_scale(450.0, 4), (500.0, 100.0));
        assert_eq!(nice_scale(24.0, 5), (25.0, 5.0));
        assert_eq!(nice_scale(0.0, 4), (1.0, 0.25));
        assert_eq!(nice_scale(f64::NAN, 4), (1.0, 0.25));
        let (top, step) = nice_scale(3135.0, 4);
        assert!(top >= 3135.0 && (top / step).round() <= 5.0);
    }

    #[test]
    fn formats() {
        assert_eq!(thousands(1_234_567), "1,234,567");
        assert_eq!(thousands(-1000), "-1,000");
        assert_eq!(tick(2500.0), "2,500");
        assert_eq!(tick(2.5), "2.5");
        assert_eq!(watts(41.51), "41.5");
        assert_eq!(watts(312.4), "312");
        assert_eq!(num(None, 1), "n/a");
        assert_eq!(num(Some(f64::NAN), 1), "n/a");
        assert_eq!(num(Some(3000.0), 0), "3,000");
        assert_eq!(num(Some(1234.56), 1), "1,234.6");
        assert_eq!(num(Some(-0.04), 1), "0.0");
        assert_eq!(num(Some(-1500.0), 0), "-1,500");
        assert_eq!(num(Some(999.96), 1), "1,000.0");
        assert_eq!(ago(300_000), "-5 min");
        assert_eq!(ago(45_000), "-45 s");
        assert_eq!(ago(10), "now");
        assert_eq!(span_label(2000), "2 s");
        assert_eq!(span_label(1500), "1.5 s");
        assert_eq!(span_label(120_000), "2 min");
    }
}
