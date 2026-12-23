//! Server-rendered SVG line charts.
//!
//! Marks follow the project's chart rules (docs/DESIGN.md): 2px lines, an end
//! dot with a surface ring, a 10% area wash for single-series charts, hairline
//! solid grid, a dashed reference line carrying its name and number, one axis
//! per chart, a legend for two or more series, and a table view for every chart.
//! The hover layer (crosshair and tooltip) is drawn by `assets/app.js` from the
//! JSON data block emitted next to each chart.

use std::fmt::Write;

use maud::{Html, html, json::Json};
use serde::Serialize;

use crate::format::{ago, nice_scale, tick};

// Drawing units match CSS pixels at a typical card width (about 480px), so
// 12px text stays 12px; the chart scales with its card.
const W: f64 = 480.0;
const H: f64 = 190.0;
const X0: f64 = 44.0;
const X1: f64 = 420.0;
const Y0: f64 = 12.0;
const Y1: f64 = 164.0;

/// One line on a chart.
#[derive(Debug)]
pub struct Series {
    pub name: &'static str,
    /// Categorical slot, 1 to 4 (fixed order, never cycled).
    pub slot: u8,
    /// One value per entry in [`Chart::times`]; `None` breaks the line.
    pub values: Vec<Option<f64>>,
}

/// A dashed horizontal reference line (a limit or threshold).
#[derive(Debug)]
pub struct RefLine {
    pub name: &'static str,
    pub value: f64,
}

#[derive(Debug)]
pub struct Chart {
    /// Element id, stable across frames so the hover layer can follow it.
    pub id: &'static str,
    pub title: &'static str,
    /// Unit shown after values, e.g. "%", "GiB".
    pub unit: &'static str,
    /// Decimals for values in labels, tooltips and tables.
    pub decimals: usize,
    /// Sample times in Unix ms, oldest first.
    pub times: Vec<u64>,
    /// Visible time range in Unix ms.
    pub t0: u64,
    pub t1: u64,
    /// The y axis reaches at least this value.
    pub y_min_top: f64,
    pub series: Vec<Series>,
    pub reference: Option<RefLine>,
    /// A gap between samples longer than this breaks the line (an outage).
    pub gap_ms: u64,
    /// Shown under the title, e.g. when points are peaks of several samples.
    pub note: Option<String>,
}

#[derive(Serialize)]
struct Data<'a> {
    t: &'a [u64],
    t1: u64,
    x0: f64,
    x1: f64,
    tmin: u64,
    tmax: u64,
    y0: f64,
    y1: f64,
    top: f64,
    unit: &'a str,
    d: usize,
    s: Vec<DataSeries<'a>>,
}

#[derive(Serialize)]
struct DataSeries<'a> {
    n: &'a str,
    k: u8,
    v: &'a [Option<f64>],
}

impl Chart {
    fn x(&self, t: u64) -> f64 {
        let span = self.t1.saturating_sub(self.t0).max(1) as f64;
        X0 + (t.saturating_sub(self.t0) as f64 / span) * (X1 - X0)
    }

    fn data_max(&self) -> f64 {
        self.series
            .iter()
            .flat_map(|s| s.values.iter().flatten())
            .copied()
            .chain(self.reference.as_ref().map(|r| r.value))
            .fold(self.y_min_top, f64::max)
    }

    /// Splits a series into runs without gaps: (x, value) pairs.
    fn runs(&self, values: &[Option<f64>]) -> Vec<Vec<(f64, f64)>> {
        let mut runs: Vec<Vec<(f64, f64)>> = Vec::new();
        let mut prev_t: Option<u64> = None;
        for (t, v) in self.times.iter().zip(values) {
            let Some(v) = v.filter(|v| v.is_finite()) else {
                prev_t = None;
                continue;
            };
            let continues = prev_t.is_some_and(|p| t.saturating_sub(p) <= self.gap_ms);
            if !continues {
                runs.push(Vec::new());
            }
            runs.last_mut().expect("pushed above").push((self.x(*t), v));
            prev_t = Some(*t);
        }
        runs
    }

    pub fn render(&self) -> Html {
        let (top, step) = nice_scale(self.data_max(), 4);
        let y = |v: f64| Y1 - (v / top).clamp(0.0, 1.0) * (Y1 - Y0);
        let steps = (top / step).round() as u32;
        let ticks: Vec<f64> = (0..=steps).map(|i| f64::from(i) * step).collect();
        let window = self.t1.saturating_sub(self.t0);
        let x_step = match window {
            0..=90_000 => 15_000,
            90_001..=360_000 => 60_000,
            _ => 300_000,
        };
        let x_ticks: Vec<u64> = (0..=window / x_step).map(|i| i * x_step).collect();
        let single = self.series.len() == 1;
        let data = Data {
            t: &self.times,
            t1: self.t1,
            x0: X0,
            x1: X1,
            tmin: self.t0,
            tmax: self.t1,
            y0: Y0,
            y1: Y1,
            top,
            unit: self.unit,
            d: self.decimals,
            s: self
                .series
                .iter()
                .map(|s| DataSeries {
                    n: s.name,
                    k: s.slot,
                    v: &s.values,
                })
                .collect(),
        };
        let latest = self.series.first().and_then(|s| {
            s.values
                .iter()
                .zip(&self.times)
                .rev()
                .find_map(|(v, t)| v.map(|v| (*t, v)))
        });
        let summary = self.summary(latest.map(|(_, v)| v));

        html! {
            div class="chart" id=(self.id) {
                div class="chart-head" {
                    h3 {
                        (self.title)
                        @if let Some(n) = &self.note { " " span class="note" { (n) } }
                    }
                    @if !single {
                        ul class="legend" {
                            @for s in &self.series {
                                li { span class={"key s" (s.slot)} aria-hidden="true" {} (s.name) }
                            }
                        }
                    }
                }
                svg class="plot" viewBox={"0 0 " (W) " " (H)} role="img" aria-label=(summary)
                    tabindex="0" {
                    g class="grid" {
                        @for v in &ticks {
                            line x1=(X0) x2=(X1) y1=(fmt(y(*v))) y2=(fmt(y(*v))) {}
                            text class="ytick" x=(X0 - 6.0) y=(fmt(y(*v) + 4.0)) { (tick(*v)) }
                        }
                        @for off in &x_ticks {
                            text class="xtick" x=(fmt(self.x(self.t1 - off))) y=(H - 6.0) { (ago(*off)) }
                        }
                    }
                    line class="baseline" x1=(X0) x2=(X1) y1=(Y1) y2=(Y1) {}
                    @if let Some(r) = &self.reference {
                        g class="ref" {
                            line x1=(X0) x2=(X1) y1=(fmt(y(r.value))) y2=(fmt(y(r.value))) {}
                            text x=(X1) y=(fmt(y(r.value) - 5.0)) {
                                (r.name) " " (crate::format::num(Some(r.value), 0)) " " (self.unit)
                            }
                        }
                    }
                    @for s in &self.series {
                        @let runs = self.runs(&s.values);
                        @if single {
                            @for run in &runs {
                                path class={"area s" (s.slot)} d=(area_path(run, &y)) {}
                            }
                        }
                        @for run in &runs {
                            path class={"line s" (s.slot)} d=(line_path(run, &y)) {}
                        }
                        @if single {
                            @if let Some(&(x, v)) = runs.last().and_then(|r| r.last()) {
                                circle class={"dot s" (s.slot)} cx=(fmt(x)) cy=(fmt(y(v))) r="4" {}
                                text class="endlabel" x=(fmt(x + 9.0)) y=(fmt(y(v) + 4.0)) {
                                    (crate::format::num(Some(v), self.decimals))
                                }
                            }
                        }
                    }
                    line class="xhair" x1="0" x2="0" y1=(Y0) y2=(Y1) visibility="hidden" {}
                    g class="hoverdots" {
                        @for s in &self.series {
                            circle class={"dot s" (s.slot)} r="4" cx="0" cy="0" visibility="hidden" {}
                        }
                    }
                }
                // maud's Json escapes `<`, `>` and `&`, so data cannot close the script element.
                script type="application/json" class="chart-data" { (Json(&data)) }
                (self.table())
            }
        }
    }

    fn summary(&self, latest: Option<f64>) -> String {
        match latest {
            Some(v) => format!(
                "{}: {} {} now",
                self.title,
                crate::format::num(Some(v), self.decimals),
                self.unit
            ),
            None => format!("{}: no data", self.title),
        }
    }

    /// The chart's table view: up to 30 rows, newest first.
    fn table(&self) -> Html {
        const ROWS: usize = 30;
        let n = self.times.len();
        let stride = n.div_ceil(ROWS).max(1);
        let rows: Vec<usize> = (0..n).rev().step_by(stride).collect();
        html! {
            details class="table-view" data-key=(self.id) {
                summary { "Table" span class="sr-only" { " of " (self.title) } }
                table {
                    thead {
                        tr {
                            th scope="col" { "Time" }
                            @for s in &self.series {
                                th scope="col" { (s.name) " (" (self.unit) ")" }
                            }
                        }
                    }
                    tbody {
                        @for i in &rows {
                            tr {
                                td { (ago(self.t1.saturating_sub(self.times[*i]))) }
                                @for s in &self.series {
                                    td { (crate::format::num(s.values[*i], self.decimals)) }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn fmt(v: f64) -> String {
    format!("{v:.1}")
}

fn line_path(run: &[(f64, f64)], y: &impl Fn(f64) -> f64) -> String {
    let mut d = String::new();
    for (i, (x, v)) in run.iter().enumerate() {
        d.push(if i == 0 { 'M' } else { 'L' });
        let _ = write!(d, "{x:.1} {:.1}", y(*v));
    }
    // A single point still needs a visible mark.
    if run.len() == 1 {
        d.push_str(" h0.1");
    }
    d
}

fn area_path(run: &[(f64, f64)], y: &impl Fn(f64) -> f64) -> String {
    let (Some(first), Some(last)) = (run.first(), run.last()) else {
        return String::new();
    };
    format!(
        "{} L{:.1} {Y1} L{:.1} {Y1} Z",
        line_path(run, y),
        last.0,
        first.0
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chart(times: Vec<u64>, values: Vec<Option<f64>>) -> Chart {
        Chart {
            id: "c",
            title: "Test",
            unit: "%",
            decimals: 0,
            t0: 0,
            t1: 10_000,
            times,
            y_min_top: 100.0,
            series: vec![Series {
                name: "GPU",
                slot: 1,
                values,
            }],
            reference: None,
            gap_ms: 3000,
            note: None,
        }
    }

    #[test]
    fn gaps_and_missing_values_break_the_line() {
        let c = chart(
            vec![1000, 2000, 3000, 9000, 10_000],
            vec![Some(1.0), Some(2.0), None, Some(4.0), Some(5.0)],
        );
        let runs = c.runs(&c.series[0].values);
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].len(), 2);
        assert_eq!(runs[1].len(), 2);
    }

    #[test]
    fn renders_json_that_cannot_escape_its_script() {
        let mut c = chart(vec![1000], vec![Some(1.0)]);
        c.series[0].name = "</script><b>";
        let html = c.render().into_string();
        assert!(!html.contains("</script><b>"));
        assert!(html.contains("\\u003c/script\\u003e"));
    }

    #[test]
    fn flat_single_and_odd_values_render() {
        for values in [
            vec![Some(0.0), Some(0.0)],
            vec![Some(42.0), Some(42.0)],
            vec![Some(f64::NAN), Some(f64::INFINITY)],
        ] {
            let c = chart(vec![1000, 2000], values);
            let html = c.render().into_string();
            assert!(html.contains("<svg"));
            // Non-finite values never reach the drawing.
            assert!(!html.contains("NaN") && !html.contains("inf"));
        }
        let c = chart(vec![1000], vec![Some(5.0)]);
        assert!(c.render().into_string().contains(" h0.1"));
    }

    #[test]
    fn table_is_thinned_to_thirty_rows() {
        let n = 900;
        let c = chart(
            (0..n).map(|i| i * 10).collect(),
            (0..n).map(|i| Some(i as f64)).collect(),
        );
        let html = c.table().into_string();
        assert_eq!(html.matches("<tr>").count(), 30 + 1);
    }

    #[test]
    fn empty_chart_renders() {
        let c = chart(Vec::new(), Vec::new());
        let html = c.render().into_string();
        assert!(html.contains("no data"));
    }
}
