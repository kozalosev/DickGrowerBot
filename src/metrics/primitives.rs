#[cfg(test)]
#[path = "tests/primitives.rs"]
mod tests;

use prometheus::{HistogramOpts, IntCounter, IntCounterVec, IntGauge, Opts};
#[cfg(test)]
use prometheus::{Encoder, TextEncoder};
use std::fmt::Display;
use std::marker::PhantomData;
use std::sync::LazyLock;

/// Every metric of our own is registered here.
pub static REGISTRY: LazyLock<prometheus::Registry> = LazyLock::new(prometheus::Registry::new);

pub struct Counter(IntCounter);
pub struct Gauge(IntGauge);
pub struct CounterVec(IntCounterVec);
pub struct Histogram(prometheus::Histogram);
pub struct HistogramVec(prometheus::HistogramVec);

/// Counts by one label, whose values are the `Display` strings of `L`.
pub struct LabeledCounter<L> {
    vec: CounterVec,
    label: PhantomData<L>,
}

/// How far each subject gets within a window, counted as the thresholds it reaches.
///
/// A count per subject can't be a label, so whoever keeps the count reports each new value, and
/// only the ones on a short, fixed list are counted. The series form a survival curve: the first is
/// everyone, and each later one is how many got that far.
pub struct ThresholdCurve {
    vec: CounterVec,
    thresholds: &'static [u64],
}

impl Counter {
    pub fn new(name: &str, help: &str) -> Self {
        Self(register(name, IntCounter::with_opts(Opts::new(name, help))))
    }

    pub fn inc(&self) {
        self.0.inc()
    }

    pub fn inc_by(&self, count: u64) {
        self.0.inc_by(count)
    }
}

impl Gauge {
    pub fn new(name: &str, help: &str) -> Self {
        Self(register(name, IntGauge::with_opts(Opts::new(name, help))))
    }

    /// A gauge is a `float64` on the wire whatever is put in it; `IntGauge` holds an `i64` only
    /// to keep the arithmetic exact in the process.
    ///
    /// Takes a bare `i64` rather than a conversion: `domain_types` implements `SaturatingInto`
    /// only for the pairs that can lose something, so a caller already holding an `i64` — a Unix
    /// timestamp, say — could not satisfy such a bound at all. The narrowing is named where it
    /// happens instead.
    pub fn set(&self, value: i64) {
        self.0.set(value)
    }

    pub fn inc(&self) {
        self.0.inc()
    }

    pub fn dec(&self) {
        self.0.dec()
    }
}

impl Histogram {
    pub fn new(name: &str, help: &str, buckets: &[f64]) -> Self {
        let opts = HistogramOpts::new(name, help).buckets(buckets.to_vec());
        Self(register(name, prometheus::Histogram::with_opts(opts)))
    }

    pub fn observe(&self, value: f64) {
        self.0.observe(value)
    }

    #[cfg(test)]
    pub fn sample_count(&self) -> u64 {
        self.0.get_sample_count()
    }
}

impl HistogramVec {
    pub fn new(name: &str, help: &str, labels: &[&str], buckets: &[f64]) -> Self {
        let opts = HistogramOpts::new(name, help).buckets(buckets.to_vec());
        Self(register(name, prometheus::HistogramVec::new(opts, labels)))
    }

    /// Records an observation on the child histogram identified by these label values, given in
    /// the same order as the labels passed to [`HistogramVec::new`].
    pub fn observe(&self, label_values: &[&str], value: f64) {
        self.0.with_label_values(label_values).observe(value)
    }
}

impl CounterVec {
    pub fn new(name: &str, help: &str, labels: &[&str]) -> Self {
        Self(register(name, IntCounterVec::new(Opts::new(name, help), labels)))
    }

    /// Increments the child counter identified by these label values, given in the same order as
    /// the labels passed to [`CounterVec::new`].
    pub fn inc(&self, label_values: &[&str]) {
        self.counter(label_values).inc()
    }

    /// Returns the child counter identified by these label values, given in the
    /// same order as the labels passed to [`CounterVec::new`].
    pub fn counter(&self, label_values: &[&str]) -> Counter {
        Counter(self.0.with_label_values(label_values))
    }
}

impl<L: Display> LabeledCounter<L> {
    /// Every one of `values` is exported at zero from the start.
    pub fn new(name: &str, help: &str, label: &str, values: impl IntoIterator<Item = L>) -> Self {
        let vec = CounterVec::new(name, help, &[label]);
        values.into_iter()
            .for_each(|value| { vec.counter(&[&value.to_string()]); });
        Self { vec, label: PhantomData }
    }

    pub fn record(&self, value: L) {
        self.vec.inc(&[&value.to_string()])
    }

    #[cfg(test)]
    pub fn count(&self, value: L) -> u64 {
        self.vec.counter(&[&value.to_string()]).0.get()
    }
}

impl ThresholdCurve {
    pub fn new(name: &str, help: &str, thresholds: &'static [u64]) -> Self {
        let vec = CounterVec::new(name, help, &["reached"]);
        for threshold in thresholds {
            vec.counter(&[&threshold.to_string()]);
        }
        Self { vec, thresholds }
    }

    /// Reports that a subject's count has just become `count`.
    pub fn observe(&self, count: u64) {
        if self.thresholds.contains(&count) {
            self.vec.counter(&[&count.to_string()]).inc()
        }
    }
}

/// Registers a metric that has just been created. Panics if it is invalid or its name is taken.
pub fn register<C>(name: &str, created: prometheus::Result<C>) -> C
where
    C: prometheus::core::Collector + Clone + 'static,
{
    let metric = created
        .unwrap_or_else(|e| panic!("unable to create the {name} metric: {e}"));
    REGISTRY.register(Box::new(metric.clone()))
        .unwrap_or_else(|e| panic!("unable to register the {name} metric: {e}"));
    metric
}

/// The `/metrics` body, as the endpoint would render our own registry.
#[cfg(test)]
pub fn render_metrics() -> String {
    let mut buffer = vec![];
    TextEncoder::new().encode(&REGISTRY.gather(), &mut buffer)
        .expect("couldn't encode the metrics");
    String::from_utf8(buffer)
        .expect("the metrics buffer is not valid UTF-8")
}
