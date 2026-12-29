use super::*;

const MAX: Duration = Duration::from_hours(1);

#[test]
fn the_back_off_doubles_with_every_failure() {
    let base = Duration::from_mins(1);
    assert_eq!(backoff(base, AttemptsCount::new(0), MAX), Duration::from_mins(1));
    assert_eq!(backoff(base, AttemptsCount::new(1), MAX), Duration::from_mins(2));
    assert_eq!(backoff(base, AttemptsCount::new(2), MAX), Duration::from_mins(4));
    assert_eq!(backoff(base, AttemptsCount::new(3), MAX), Duration::from_mins(8));
}

#[test]
fn the_back_off_never_grows_past_its_cap() {
    let base = Duration::from_mins(1);
    assert_eq!(backoff(base, AttemptsCount::new(30), MAX), MAX);
    // The shift that would overflow must give the cap, not a wrapped-around delay of nothing.
    assert_eq!(backoff(base, AttemptsCount::new(u32::MAX), MAX), MAX);
}

#[tokio::test]
async fn a_refused_connection_never_reached_telegram() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("couldn't bind a port");
    let address = listener.local_addr().expect("couldn't read the address");
    drop(listener);

    let client = reqwest::Client::builder()
        .no_proxy()
        .build().expect("couldn't build the client");

    let error = client.get(format!("http://{address}")).send().await.expect_err("nothing listens there");
    assert!(never_reached_telegram(&RequestError::Network(error.into())));
}

/// A request that timed out may have been carried out, so it still counts as an attempt.
#[tokio::test]
async fn a_timed_out_request_may_have_reached_telegram() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("couldn't bind a port");
    let address = listener.local_addr().expect("couldn't read the address");
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_millis(100))
        .build().expect("couldn't build the client");

    let error = client.get(format!("http://{address}")).send().await.expect_err("nothing ever answers");
    assert!(!never_reached_telegram(&RequestError::Network(error.into())));
    drop(listener);
}

#[test]
fn an_answer_from_telegram_is_not_a_connection_failure() {
    let api = RequestError::Api(teloxide::ApiError::MessageToDeleteNotFound);
    assert!(!never_reached_telegram(&api));
}
