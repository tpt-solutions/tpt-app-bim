// SPDX-License-Identifier: MIT OR Apache-2.0
//! Live updates over WebSocket (todo.md Phase 3.3, ADR-0020).
//!
//! A client opens `GET /api/v1/projects/{pid}/sync` as a WebSocket. It offers the subprotocols
//! `tpt.sync` and `bearer.<token>`; the token is checked before the connection switches protocols,
//! and the server answers with `tpt.sync`. The server then sends one `hello` message and, from then
//! on, one text message per change in that project: `{"type", "project_id", "id"}`. The socket is
//! one-way for data. The client may send ping and close frames, and anything else it sends is ignored.
//!
//! Change messages are not stored. A client that was disconnected must reload what it shows. A
//! client that falls behind gets a `resync` message and should reload too.

use std::collections::HashMap;
use std::io;
use std::sync::{Mutex, OnceLock};

use sha1::{Digest, Sha1};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::broadcast;

/// The subprotocol the server answers with.
pub const SUBPROTOCOL: &str = "tpt.sync";

/// Messages buffered per project before a slow client is told to resync.
pub const CHANNEL_CAPACITY: usize = 256;

/// Largest frame accepted from a client, in bytes. The client sends only control frames.
pub const MAX_FRAME_BYTES: u64 = 64 * 1024;

const GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
const OP_TEXT: u8 = 0x1;
const OP_CLOSE: u8 = 0x8;
const OP_PING: u8 = 0x9;
const OP_PONG: u8 = 0xA;

/// A change in one project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    /// For example `issue.created`, `issue.updated`, `model.ready`, `clash.completed`, `clash.failed`.
    pub kind: &'static str,
    pub project_id: String,
    /// The id of the thing that changed.
    pub id: String,
}

impl Event {
    /// The message sent to clients: one flat JSON object.
    pub fn to_json(&self) -> String {
        nanojson::stringify_as(|s| {
            s.object_begin()?;
            for (key, value) in [
                ("type", self.kind),
                ("project_id", self.project_id.as_str()),
                ("id", self.id.as_str()),
            ] {
                s.member(key)?;
                s.string(value)?;
            }
            s.object_end()
        })
        .expect("flat object always encodes")
    }
}

/// Per-project broadcast channels. A project's channel is created when the first client subscribes
/// or the first change is published.
#[derive(Default)]
pub struct EventHub {
    channels: Mutex<HashMap<String, broadcast::Sender<String>>>,
}

impl EventHub {
    pub fn subscribe(&self, project_id: &str) -> broadcast::Receiver<String> {
        let mut channels = self.channels.lock().unwrap_or_else(|p| p.into_inner());
        channels
            .entry(project_id.to_string())
            .or_insert_with(|| broadcast::channel(CHANNEL_CAPACITY).0)
            .subscribe()
    }

    /// Send a change to the project's clients. With no clients, nothing happens.
    pub fn publish(&self, event: &Event) {
        let channels = self.channels.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(tx) = channels.get(&event.project_id) {
            let _ = tx.send(event.to_json());
        }
    }
}

/// The hub the server publishes to. One per process.
pub fn shared() -> &'static EventHub {
    static HUB: OnceLock<EventHub> = OnceLock::new();
    HUB.get_or_init(EventHub::default)
}

/// Publish a change on the shared hub.
pub fn announce(kind: &'static str, project_id: &str, id: &str) {
    shared().publish(&Event {
        kind,
        project_id: project_id.to_string(),
        id: id.to_string(),
    });
}

/// The `Sec-WebSocket-Accept` value for a client's `Sec-WebSocket-Key` (RFC 6455 section 4.2.2).
pub fn accept_key(client_key: &str) -> String {
    let mut hasher = Sha1::new();
    hasher.update(client_key.as_bytes());
    hasher.update(GUID.as_bytes());
    base64_encode(&hasher.finalize())
}

/// True if `key` is a base64 string that decodes to 16 bytes, as a client key must.
pub fn is_valid_client_key(key: &str) -> bool {
    key.len() == 24
        && key.ends_with("==")
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/' || b == b'=')
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Standard base64 with padding.
pub fn base64_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(B64[(n >> 18) as usize & 63] as char);
        out.push(B64[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            B64[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            B64[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

/// A frame received from the client.
#[derive(Debug, PartialEq, Eq)]
pub enum Frame {
    Text(Vec<u8>),
    Binary,
    Ping(Vec<u8>),
    Pong,
    Close,
}

/// Read one client frame. Client frames must be masked and must not be fragmented.
pub async fn read_frame<R: AsyncRead + Unpin>(reader: &mut R) -> io::Result<Frame> {
    let mut head = [0u8; 2];
    reader.read_exact(&mut head).await?;
    let fin = head[0] & 0x80 != 0;
    let opcode = head[0] & 0x0F;
    let masked = head[1] & 0x80 != 0;
    if !fin {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "fragmented frames are not accepted",
        ));
    }
    if !masked {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "client frames must be masked",
        ));
    }
    let len = match head[1] & 0x7F {
        126 => u64::from(reader.read_u16().await?),
        127 => reader.read_u64().await?,
        n => u64::from(n),
    };
    if len > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "frame too large",
        ));
    }
    let mut mask = [0u8; 4];
    reader.read_exact(&mut mask).await?;
    let mut payload = vec![0u8; len as usize];
    reader.read_exact(&mut payload).await?;
    for (i, b) in payload.iter_mut().enumerate() {
        *b ^= mask[i % 4];
    }
    Ok(match opcode {
        OP_TEXT => Frame::Text(payload),
        0x2 => Frame::Binary,
        OP_CLOSE => Frame::Close,
        OP_PING => Frame::Ping(payload),
        OP_PONG => Frame::Pong,
        _ => return Err(io::Error::new(io::ErrorKind::InvalidData, "unknown opcode")),
    })
}

/// Write one server frame. Server frames are not masked.
pub async fn write_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    opcode: u8,
    payload: &[u8],
) -> io::Result<()> {
    let mut frame = Vec::with_capacity(payload.len() + 10);
    frame.push(0x80 | opcode);
    match payload.len() {
        n if n < 126 => frame.push(n as u8),
        n if n <= u16::MAX as usize => {
            frame.push(126);
            frame.extend_from_slice(&(n as u16).to_be_bytes());
        }
        n => {
            frame.push(127);
            frame.extend_from_slice(&(n as u64).to_be_bytes());
        }
    }
    frame.extend_from_slice(payload);
    writer.write_all(&frame).await?;
    writer.flush().await
}

async fn write_text<W: AsyncWrite + Unpin>(writer: &mut W, text: &str) -> io::Result<()> {
    write_frame(writer, OP_TEXT, text.as_bytes()).await
}

fn hello(project_id: &str) -> String {
    nanojson::stringify_as(|s| {
        s.object_begin()?;
        s.member("type")?;
        s.string("hello")?;
        s.member("project_id")?;
        s.string(project_id)?;
        s.object_end()
    })
    .expect("flat object always encodes")
}

fn resync(project_id: &str) -> String {
    nanojson::stringify_as(|s| {
        s.object_begin()?;
        s.member("type")?;
        s.string("resync")?;
        s.member("project_id")?;
        s.string(project_id)?;
        s.object_end()
    })
    .expect("flat object always encodes")
}

/// Run one subscription on an upgraded connection until either side closes it.
pub async fn serve<IO>(io: IO, project_id: String)
where
    IO: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let mut rx = shared().subscribe(&project_id);
    let (mut reader, mut writer) = tokio::io::split(io);
    if write_text(&mut writer, &hello(&project_id)).await.is_err() {
        return;
    }
    loop {
        tokio::select! {
            event = rx.recv() => match event {
                Ok(text) => {
                    if write_text(&mut writer, &text).await.is_err() {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    if write_text(&mut writer, &resync(&project_id)).await.is_err() {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Closed) => break,
            },
            frame = read_frame(&mut reader) => match frame {
                Ok(Frame::Ping(payload)) => {
                    if write_frame(&mut writer, OP_PONG, &payload).await.is_err() {
                        break;
                    }
                }
                Ok(Frame::Close) => {
                    let _ = write_frame(&mut writer, OP_CLOSE, &[]).await;
                    break;
                }
                Ok(_) => {}
                Err(_) => break,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accept_key_matches_the_rfc_example() {
        // RFC 6455 section 1.3.
        assert_eq!(
            accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }

    #[test]
    fn base64_matches_known_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foob"), "Zm9vYg==");
        assert_eq!(base64_encode(b"Man"), "TWFu");
    }

    #[test]
    fn client_keys_are_checked_by_shape() {
        assert!(is_valid_client_key("dGhlIHNhbXBsZSBub25jZQ=="));
        assert!(!is_valid_client_key("short"));
        assert!(!is_valid_client_key("dGhlIHNhbXBsZSBub25jZQ=!"));
    }

    #[test]
    fn events_encode_as_flat_json() {
        let e = Event {
            kind: "issue.created",
            project_id: "p".into(),
            id: "i".into(),
        };
        assert_eq!(
            e.to_json(),
            r#"{"type":"issue.created","project_id":"p","id":"i"}"#
        );
    }

    #[tokio::test]
    async fn a_masked_client_text_frame_is_read() {
        // A client frame: FIN text, masked, 5 bytes "hello" masked with key 1,2,3,4.
        let key = [1u8, 2, 3, 4];
        let mut data = vec![0x81, 0x85];
        data.extend_from_slice(&key);
        for (i, b) in b"hello".iter().enumerate() {
            data.push(b ^ key[i % 4]);
        }
        let mut cursor = std::io::Cursor::new(data);
        assert_eq!(
            read_frame(&mut cursor).await.unwrap(),
            Frame::Text(b"hello".to_vec())
        );
    }

    #[tokio::test]
    async fn unmasked_and_fragmented_client_frames_are_refused() {
        let mut unmasked = std::io::Cursor::new(vec![0x81, 0x02, b'h', b'i']);
        assert!(read_frame(&mut unmasked).await.is_err());
        let mut fragmented = std::io::Cursor::new(vec![0x01, 0x80, 0, 0, 0, 0]);
        assert!(read_frame(&mut fragmented).await.is_err());
    }

    #[tokio::test]
    async fn server_frames_have_the_right_length_encoding() {
        let mut out = Vec::new();
        write_frame(&mut out, OP_TEXT, b"abc").await.unwrap();
        assert_eq!(out, vec![0x81, 3, b'a', b'b', b'c']);
        let big = vec![b'x'; 200];
        let mut out = Vec::new();
        write_frame(&mut out, OP_TEXT, &big).await.unwrap();
        assert_eq!(&out[..4], &[0x81, 126, 0, 200]);
    }

    #[tokio::test]
    async fn a_subscriber_gets_published_changes_and_answers_pings() {
        let project = "project-under-test".to_string();
        let (server_side, mut client) = tokio::io::duplex(4096);
        let task = tokio::spawn(serve(server_side, project.clone()));

        // hello first
        assert_eq!(read_server_text(&mut client).await, hello(&project));

        // A change published to the hub reaches the client.
        announce("issue.created", &project, "issue-1");
        let text = read_server_text(&mut client).await;
        assert!(text.contains(r#""type":"issue.created""#), "{text}");
        assert!(text.contains(r#""id":"issue-1""#), "{text}");

        // A masked ping is answered with a pong carrying the same payload.
        let key = [9u8, 8, 7, 6];
        let mut ping = vec![0x89, 0x82];
        ping.extend_from_slice(&key);
        ping.push(b'o' ^ key[0]);
        ping.push(b'k' ^ key[1]);
        tokio::io::AsyncWriteExt::write_all(&mut client, &ping)
            .await
            .unwrap();
        let mut pong = [0u8; 4];
        tokio::io::AsyncReadExt::read_exact(&mut client, &mut pong)
            .await
            .unwrap();
        assert_eq!(pong, [0x8A, 2, b'o', b'k']);

        // A close ends the session.
        tokio::io::AsyncWriteExt::write_all(&mut client, &[0x88, 0x80, 0, 0, 0, 0])
            .await
            .unwrap();
        task.await.unwrap();
    }

    /// Read one unmasked server text frame.
    async fn read_server_text(client: &mut tokio::io::DuplexStream) -> String {
        let mut head = [0u8; 2];
        tokio::io::AsyncReadExt::read_exact(client, &mut head)
            .await
            .unwrap();
        assert_eq!(head[0], 0x81, "server text frame");
        let len = head[1] as usize;
        assert!(len < 126, "short frames only in this test");
        let mut payload = vec![0u8; len];
        tokio::io::AsyncReadExt::read_exact(client, &mut payload)
            .await
            .unwrap();
        String::from_utf8(payload).unwrap()
    }
}
