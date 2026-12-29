use super::*;

#[tokio::test]
async fn an_unpaced_worker_never_waits() {
    let pacer = Pacer::new(RateLimit::new(0));
    let started = std::time::Instant::now();
    for _ in 0..1000 {
        pacer.ready().await;
    }
    assert!(started.elapsed() < Duration::from_millis(500));
}

/// A second's worth goes at once, and the next request waits for its turn.
#[tokio::test]
async fn a_paced_worker_waits_past_its_rate() {
    let pacer = Pacer::new(RateLimit::new(20));
    let started = std::time::Instant::now();
    for _ in 0..20 {
        pacer.ready().await;
    }
    assert!(started.elapsed() < Duration::from_millis(500));

    pacer.ready().await;
    assert!(started.elapsed() >= Duration::from_millis(40));
}

/// A batch whose paced requests outlast the lease gets a longer one.
#[test]
fn a_paced_batch_is_leased_for_as_long_as_it_takes() {
    let configured = Duration::from_mins(5);

    let unpaced = Pacer::new(RateLimit::new(0));
    assert_eq!(unpaced.lease(Limit::new(500), 2, configured), configured);

    let paced = Pacer::new(RateLimit::new(5));
    assert_eq!(paced.lease(Limit::new(50), 2, configured), configured);

    let slow = Pacer::new(RateLimit::new(1));
    let one_request_each = slow.lease(Limit::new(300), 1, configured);
    assert_eq!(one_request_each, Duration::from_secs(300) + LEASE_MARGIN);
    let two_requests_each = slow.lease(Limit::new(300), 2, configured);
    assert_eq!(two_requests_each, Duration::from_secs(600) + LEASE_MARGIN);
}
