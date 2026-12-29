/// Declares metrics, each registered when it is first used, and the function `force_registration`
/// that registers them all at once.
macro_rules! metrics {
    ($($vis:vis static $name:ident: $ty:ty = $init:expr;)+) => {
        lazy_metrics! { $($vis static $name: $ty = $init;)+ }

        fn force_registration() {
            $(LazyLock::force(&$name);)+
        }
    };
}

/// Declares metrics that are registered, and so exported, only when they are first used.
macro_rules! lazy_metrics {
    ($($vis:vis static $name:ident: $ty:ty = $init:expr;)+) => {
        $($vis static $name: LazyLock<$ty> = LazyLock::new(|| $init);)+
    };
}

/// Declares a struct of counters that differ in the value of one label. Each `method => "value"`
/// becomes a method that increments the counter of that value.
macro_rules! counter_set {
    (
        $(#[$meta:meta])*
        pub struct $set:ident by $label:literal {
            $($(#[$method_meta:meta])* $method:ident => $value:literal,)+
        }
    ) => {
        $(#[$meta])*
        pub struct $set {
            $($method: $crate::metrics::primitives::Counter,)+
        }

        impl $set {
            pub fn new(name: &str, help: &str) -> Self {
                let vec = $crate::metrics::primitives::CounterVec::new(name, help, &[$label]);
                Self {
                    $($method: vec.counter(&[$value]),)+
                }
            }

            $(
                $(#[$method_meta])*
                pub fn $method(&self) {
                    self.$method.inc()
                }
            )+
        }
    };
}

/// A static slice of [`RejectionReason`](crate::metrics::RejectionReason)s, by their bare names.
macro_rules! reasons {
    ($($reason:ident),+ $(,)?) => {
        &[$($crate::metrics::RejectionReason::$reason),+]
    };
}

pub(super) use {counter_set, lazy_metrics, metrics, reasons};
