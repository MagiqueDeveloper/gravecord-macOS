use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub(super) const BODY: &[u8] = &[0x5a; 4096];

/// A local host that answers every request by the path's last segment:
/// `length-cut` announces the whole body and closes after half of it, `chunk-cut` sends one chunk of a chunked body
/// and closes, `reset` announces the whole body and resets the connection after half of it, `chunked` sends it all
/// chunked, `close` and `close-cut` send it all or half of it with no length and close, `whole` sends it all.
pub(super) async fn cutting_host() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut seen = Vec::new();
                let mut buffer = [0_u8; 4096];
                while !seen.windows(4).any(|window| window == b"\r\n\r\n") {
                    match stream.read(&mut buffer).await {
                        Ok(0) | Err(_) => return,
                        Ok(read) => seen.extend_from_slice(&buffer[..read]),
                    }
                }
                let head = String::from_utf8_lossy(&seen).into_owned();
                let path = head.split(' ').nth(1).unwrap_or_default().to_owned();
                let half = &BODY[..BODY.len() / 2];
                let length_head = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: image/png\r\ncontent-length: {}\r\n\r\n",
                    BODY.len()
                );
                if path.ends_with("/length-cut") {
                    let _ = stream.write_all(length_head.as_bytes()).await;
                    let _ = stream.write_all(half).await;
                    let _ = stream.shutdown().await;
                } else if path.ends_with("/chunk-cut") {
                    let _ = stream
                        .write_all(
                            b"HTTP/1.1 200 OK\r\ncontent-type: image/png\r\ntransfer-encoding: chunked\r\n\r\n",
                        )
                        .await;
                    let _ = stream
                        .write_all(format!("{:x}\r\n", half.len()).as_bytes())
                        .await;
                    let _ = stream.write_all(half).await;
                    let _ = stream.write_all(b"\r\n").await;
                    let _ = stream.shutdown().await;
                } else if path.ends_with("/chunked") {
                    let _ = stream
                        .write_all(
                            b"HTTP/1.1 200 OK\r\ncontent-type: image/png\r\ntransfer-encoding: chunked\r\n\r\n",
                        )
                        .await;
                    let _ = stream
                        .write_all(format!("{:x}\r\n", BODY.len()).as_bytes())
                        .await;
                    let _ = stream.write_all(BODY).await;
                    let _ = stream.write_all(b"\r\n0\r\n\r\n").await;
                } else if path.ends_with("/close") || path.ends_with("/close-cut") {
                    let _ = stream
                        .write_all(
                            b"HTTP/1.1 200 OK\r\ncontent-type: image/png\r\nconnection: close\r\n\r\n",
                        )
                        .await;
                    let body = if path.ends_with("/close") { BODY } else { half };
                    let _ = stream.write_all(body).await;
                    let _ = stream.shutdown().await;
                } else if path.ends_with("/reset") {
                    let _ = stream.write_all(length_head.as_bytes()).await;
                    let _ = stream.write_all(half).await;
                    let _ = stream.flush().await;
                    #[allow(deprecated)]
                    let _ = stream.set_linger(Some(Duration::ZERO));
                    drop(stream);
                } else {
                    let _ = stream.write_all(length_head.as_bytes()).await;
                    let _ = stream.write_all(BODY).await;
                }
            });
        }
    });
    format!("http://{address}")
}

pub(super) fn client() -> dc_http::Client {
    dc_http::Client::new(
        dc_proto::secrets::Token::new("fixture-token"),
        dc_proto::identity::Identity::new(),
    )
    .unwrap()
}
