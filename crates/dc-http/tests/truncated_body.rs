//! A public fetch whose body is cut short never comes back as a whole answer: a connection that drops before the
//! announced length, a chunked body without its last chunk and a reset mid-body are errors, on the Discord client
//! (through the replay rewrite, the way capture runs reach a local server) and on the plain client alike. A body that
//! runs until the connection closes is not framed, so only the caller can judge it.

mod response_fixture;

use response_fixture::{BODY, client, cutting_host};
use std::time::Duration;

#[tokio::test]
async fn a_cut_body_is_an_error_on_both_clients() {
    let base = cutting_host().await;
    dc_proto::replay::set_endpoint(&base);
    let client = client();
    for (label, prefix) in [
        ("plain", format!("{base}/plain")),
        ("discord", "https://cdn.discordapp.com/fixture".to_owned()),
    ] {
        let whole = client
            .fetch_public(&format!("{prefix}/whole"))
            .await
            .unwrap_or_else(|error| panic!("{label} whole: {error}"));
        assert_eq!(whole.len(), BODY.len(), "{label} whole");
        for mode in ["length-cut", "chunk-cut", "reset"] {
            let answer = tokio::time::timeout(
                Duration::from_secs(20),
                client.fetch_public(&format!("{prefix}/{mode}")),
            )
            .await
            .expect("answered");
            assert!(
                answer.is_err(),
                "{label} {mode}: a cut body came back whole ({} bytes)",
                answer.map(|bytes| bytes.len()).unwrap_or_default()
            );
        }
    }
}
