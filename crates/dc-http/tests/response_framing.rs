//! Test plain HTTP framing in a separate integration test process. The
//! truncated-body test installs a process-wide replay endpoint whose
//! listener goes away with its Tokio runtime.

mod response_fixture;

use response_fixture::{BODY, client, cutting_host};
use std::time::Duration;

#[tokio::test]
async fn a_body_is_framed_only_when_its_end_was_announced() {
    let base = cutting_host().await;
    let client = client();
    for (mode, framed, length) in [
        ("whole", true, BODY.len()),
        ("chunked", true, BODY.len()),
        ("close", false, BODY.len()),
        ("close-cut", false, BODY.len() / 2),
    ] {
        let fetched = tokio::time::timeout(
            Duration::from_secs(20),
            client.fetch_public_hedged(&format!("{base}/framing/{mode}"), Duration::from_secs(5)),
        )
        .await
        .expect("answered")
        .unwrap_or_else(|error| panic!("{mode}: {error}"));
        assert_eq!(fetched.framed, framed, "{mode}");
        assert_eq!(fetched.bytes.len(), length, "{mode}");
    }
}
