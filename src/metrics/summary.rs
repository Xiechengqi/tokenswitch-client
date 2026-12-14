//! Prometheus summaries with bounded storage even if nobody scrapes /metrics.
//! Keep counter and gauge handling in the standard exporter. Aggregate samples
//! on arrival instead of retaining an unbounded queue between scrapes.
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Instant;

use metrics::{
    Counter, Gauge, Histogram, HistogramFn, Key, KeyName, Metadata, Recorder, SharedString, Unit,
};
use metrics_exporter_prometheus::{formatting, PrometheusBuilder, PrometheusRecorder};
use metrics_util::storage::Summary;

const QUANTILES: [f64; 7] = [0.0, 0.5, 0.9, 0.95, 0.99, 0.999, 1.0];
const WINDOW_SECONDS: u64 = 20;
const WINDOWS: u64 = 3;
const EXACT: usize = 256;

fn sketch() -> Summary {
    // Nonnegative durations and byte sizes. 2304 logarithmic bins at
    // 0.5% relative accuracy span nearly ten orders of magnitude.
    Summary::new(0.005, 2304, 1.0e-9)
}

enum Samples {
    Exact(Vec<f64>),
    Dense(Box<Summary>),
}

impl Samples {
    fn record(&mut self, value: f64) {
        if let Self::Exact(values) = self {
            if values.len() < EXACT {
                values.push(value);
                return;
            }
            let mut summary = sketch();
            for &v in values.iter() {
                summary.add(v);
            }
            *self = Self::Dense(Box::new(summary));
        }
        if let Self::Dense(summary) = self {
            summary.add(value);
        }
    }
}

#[derive(Default)]
struct Rolling {
    buckets: VecDeque<(u64, Samples)>,
    count: u64,
    sum: f64,
}

impl Rolling {
    fn expire(&mut self, tick: u64) {
        while self
            .buckets
            .front()
            .is_some_and(|(t, _)| tick.saturating_sub(*t) >= WINDOWS)
        {
            self.buckets.pop_front();
        }
    }

    fn record(&mut self, tick: u64, value: f64) {
        self.expire(tick);
        if self.buckets.back().is_none_or(|(t, _)| *t != tick) {
            self.buckets.push_back((tick, Samples::Exact(Vec::new())));
        }
        self.buckets.back_mut().unwrap().1.record(value);
        self.count = self.count.saturating_add(1);
        self.sum += value;
    }

    fn snapshot(&mut self, tick: u64) -> [f64; 7] {
        self.expire(tick);
        let mut values = Vec::new();
        let mut dense = None;
        for (_, samples) in &self.buckets {
            match samples {
                Samples::Exact(v) => values.extend_from_slice(v),
                Samples::Dense(s) => dense
                    .get_or_insert_with(sketch)
                    .merge(s)
                    .expect("all summary windows share one configuration"),
            }
        }
        if let Some(mut s) = dense {
            for value in values {
                s.add(value);
            }
            return QUANTILES.map(|q| s.quantile(q).unwrap_or(0.0));
        }
        if values.is_empty() {
            return [0.; 7];
        }
        values.sort_unstable_by(f64::total_cmp);
        QUANTILES.map(|q| values[((values.len() - 1) as f64 * q) as usize])
    }
}

struct Series {
    begin: Instant,
    data: Mutex<Rolling>,
}

impl Series {
    fn tick(&self) -> u64 {
        self.begin.elapsed().as_secs() / WINDOW_SECONDS
    }
}

impl HistogramFn for Series {
    fn record(&self, value: f64) {
        if value.is_finite() {
            let mut data = self.data.lock().unwrap_or_else(|e| e.into_inner());
            data.record(self.tick(), value);
        }
    }
}

pub(super) struct ClientRecorder {
    base: PrometheusRecorder,
    help: RwLock<HashMap<KeyName, SharedString>>,
    series: RwLock<HashMap<Key, Arc<Series>>>,
}

impl ClientRecorder {
    pub(super) fn new() -> Self {
        Self {
            base: PrometheusBuilder::new().build_recorder(),
            help: RwLock::default(),
            series: RwLock::default(),
        }
    }

    pub(super) fn render(&self) -> String {
        let mut output = self.base.handle().render();
        // Snapshot only the handles. Never hold a registry lock when sorting
        // samples or formatting a response, or clone the whole set of sketches.
        let mut handles: Vec<_> = self
            .series
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|(key, series)| (key.clone(), series.clone()))
            .collect();
        handles.sort_unstable_by(|(a, _), (b, _)| a.name().cmp(b.name()));
        let help = self.help.read().unwrap_or_else(|e| e.into_inner()).clone();
        let mut previous = String::new();
        for (key, series) in handles {
            let (name, labels) = formatting::key_to_parts(&key, None);
            if name != previous {
                if let Some(desc) = help.get(key.name()) {
                    formatting::write_help_line(&mut output, &name, desc);
                }
                formatting::write_type_line(&mut output, &name, "summary");
                previous.clone_from(&name);
            }
            let (values, sum, count) = {
                let mut data = series.data.lock().unwrap_or_else(|e| e.into_inner());
                (data.snapshot(series.tick()), data.sum, data.count)
            };
            for (q, value) in QUANTILES.into_iter().zip(values) {
                formatting::write_metric_line(
                    &mut output,
                    &name,
                    None,
                    &labels,
                    Some(("quantile", q)),
                    value,
                    None,
                );
            }
            formatting::write_metric_line(
                &mut output,
                &name,
                Some("sum"),
                &labels,
                None::<(_, f64)>,
                sum,
                None,
            );
            formatting::write_metric_line(
                &mut output,
                &name,
                Some("count"),
                &labels,
                None::<(_, f64)>,
                count,
                None,
            );
        }
        output
    }
}

impl Recorder for ClientRecorder {
    fn describe_counter(&self, key: KeyName, unit: Option<Unit>, desc: SharedString) {
        self.base.describe_counter(key, unit, desc);
    }

    fn describe_gauge(&self, key: KeyName, unit: Option<Unit>, desc: SharedString) {
        self.base.describe_gauge(key, unit, desc);
    }

    fn describe_histogram(&self, key: KeyName, _: Option<Unit>, desc: SharedString) {
        self.help
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .entry(key)
            .or_insert(desc);
    }

    fn register_counter(&self, key: &Key, metadata: &Metadata<'_>) -> Counter {
        self.base.register_counter(key, metadata)
    }

    fn register_gauge(&self, key: &Key, metadata: &Metadata<'_>) -> Gauge {
        self.base.register_gauge(key, metadata)
    }

    fn register_histogram(&self, key: &Key, _: &Metadata<'_>) -> Histogram {
        if let Some(series) = self
            .series
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(key)
        {
            return Histogram::from_arc(series.clone());
        }
        let mut registry = self.series.write().unwrap_or_else(|e| e.into_inner());
        let series = registry.entry(key.to_retained()).or_insert_with(|| {
            Arc::new(Series {
                begin: Instant::now(),
                data: Mutex::default(),
            })
        });
        Histogram::from_arc(series.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sparse_windows_keep_exact_values_and_cumulative_totals() {
        let mut data = Rolling::default();
        for i in 0..=100 {
            data.record(0, i as f64);
        }
        let first = data.snapshot(2);
        assert_eq!(
            (first[0], first[1], first[3], first[6]),
            (0., 50., 95., 100.)
        );
        data.record(2, 17.);
        assert_eq!(data.snapshot(3), [17.; 7]);
        assert_eq!(data.snapshot(5), [0.; 7]);
        assert_eq!((data.count, data.sum), (102, 5067.));
        assert!(data.buckets.is_empty());
    }

    #[test]
    fn no_scrape_keeps_three_windows_and_bounds_high_rate_samples() {
        let mut data = Rolling::default();
        for tick in 0..12 {
            for i in 1..=5000 {
                data.record(tick, i as f64);
            }
            assert!(data.buckets.len() <= 3);
        }
        for (_, samples) in &data.buckets {
            let Samples::Dense(summary) = samples else {
                panic!("raw samples retained")
            };
            assert!(summary.estimated_size() < 32 * 1024);
        }
        data.record(12, 0.);
        let result = data.snapshot(12);
        assert_eq!((result[0], result[6]), (0., 5000.));
        assert!((result[3] - 4750.).abs() <= 25.);
        assert_eq!((data.count, data.sum), (60001, 150030000.));
        assert_eq!(data.snapshot(15), [0.; 7]);
    }

    #[test]
    fn retains_prometheus_summary_labels_and_does_not_double_count_on_scrape() {
        let recorder = ClientRecorder::new();
        metrics::with_local_recorder(&recorder, || {
            metrics::describe_histogram!("sample_seconds", "Sample time");
            for phase in ["enter", "exit", "enter"] {
                metrics::histogram!("sample_seconds","phase"=>phase).record(0.125);
            }
            metrics::counter!("sample_finished").increment(2);
            metrics::gauge!("sample_queued").set(1.);
        });
        for _ in 0..2 {
            let text = recorder.render();
            assert_eq!(text.matches("# HELP sample_seconds Sample time").count(), 1);
            assert_eq!(text.matches("# TYPE sample_seconds summary").count(), 1);
            assert_eq!(text.matches("quantile=").count(), 14);
            assert!(text.contains("sample_seconds{phase=\"enter\",quantile=\"0.95\"} 0.125\n"));
            assert!(text.contains("sample_seconds_sum{phase=\"enter\"} 0.25\n"));
            assert!(text.contains("sample_seconds_count{phase=\"enter\"} 2\n"));
            assert!(text.contains("sample_seconds_count{phase=\"exit\"} 1\n"));
            assert!(text.contains("sample_finished 2\n"));
            assert!(text.contains("sample_queued 1\n"));
        }
    }
}
