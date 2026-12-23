//! One participant's internet line: its control socket goes through a relay on 127.0.0.1, and its media path is the
//! server's ([`VoiceServer::set_cut`]). While the line is down nothing passes either way and nobody is told: what was
//! written waits (TCP sends it again when the line is back), a new connection gets no answer, a close is not heard,
//! and datagrams are lost.
use crate::server::VoiceServer;
use std::sync::Arc;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

pub struct Line {
    server: Arc<VoiceServer>,
    label: String,
    port: u16,
    down: watch::Sender<bool>,
}

impl Line {
    /// The line of `label` to `server`, up.
    pub async fn start(server: &Arc<VoiceServer>, label: &str) -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let (down, state) = watch::channel(false);
        let target = server.ws_port;
        tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                if state.has_changed().is_err() {
                    return;
                }
                tokio::spawn(relay(client, target, state.clone()));
            }
        });
        Ok(Self {
            server: server.clone(),
            label: label.to_owned(),
            port,
            down,
        })
    }

    /// What the participant connects to in place of the server's own endpoint.
    pub fn endpoint(&self) -> String {
        format!("127.0.0.1:{}", self.port)
    }

    pub fn cut(&self) {
        self.server.set_cut(&self.label, true);
        self.down.send_replace(true);
    }

    pub fn restore(&self) {
        self.server.set_cut(&self.label, false);
        self.down.send_replace(false);
    }
}

async fn relay(client: TcpStream, port: u16, down: watch::Receiver<bool>) {
    let mut up = down.clone();
    if up.wait_for(|down| !down).await.is_err() {
        return;
    }
    let Ok(server) = TcpStream::connect(("127.0.0.1", port)).await else {
        return;
    };
    let _ = (client.set_nodelay(true), server.set_nodelay(true));
    let (client_read, client_write) = client.into_split();
    let (server_read, server_write) = server.into_split();
    tokio::join!(
        pump(client_read, server_write, down.clone()),
        pump(server_read, client_write, down)
    );
}

/// Bytes, and at last the end, from one side to the other while the line is up.
async fn pump(
    mut from: impl AsyncRead + Unpin,
    mut to: impl AsyncWrite + Unpin,
    mut down: watch::Receiver<bool>,
) {
    let mut buffer = vec![0; 16 * 1024];
    loop {
        let read = from.read(&mut buffer).await.unwrap_or(0);
        if down.wait_for(|down| !down).await.is_err() {
            return;
        }
        if read == 0 || to.write_all(&buffer[..read]).await.is_err() {
            let _ = to.shutdown().await;
            return;
        }
    }
}
