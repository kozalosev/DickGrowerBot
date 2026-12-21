use anyhow::Context;
use super::Flatten;

#[test]
fn an_anyhow_chain_stays_on_one_line() {
    let error = Err::<(), _>(std::fmt::Error)
        .context("the inner context")
        .context("the outer context")
        .unwrap_err();

    let line = error.flat().to_string();

    assert_eq!(line, "the outer context: the inner context: an error occurred when formatting an argument");
    assert_eq!(line, format!("{error:#}"));
}

#[test]
fn a_boxed_chain_stays_on_one_line() {
    let error: Box<dyn std::error::Error + Send + Sync> = Err::<(), _>(std::fmt::Error)
        .context("the context")
        .unwrap_err()
        .into();

    let line = error.flat().to_string();

    assert_eq!(line, "the context: an error occurred when formatting an argument");
}
