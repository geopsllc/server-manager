use anyhow::{Context, Result, bail};
use futures::{SinkExt, StreamExt};
use serde::{Serialize, de::DeserializeOwned};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_util::codec::{Framed, LengthDelimitedCodec};

use crate::{MAX_FRAME, Request, Response};

pub type Conn<T> = Framed<T, LengthDelimitedCodec>;

pub fn framed<T: AsyncRead + AsyncWrite>(io: T) -> Conn<T> {
    let codec = LengthDelimitedCodec::builder().max_frame_length(MAX_FRAME).new_codec();
    Framed::new(io, codec)
}

pub async fn send<T, M>(conn: &mut Conn<T>, msg: &M) -> Result<()>
where
    T: AsyncRead + AsyncWrite + Unpin,
    M: Serialize,
{
    let bytes = serde_json::to_vec(msg)?;
    conn.send(bytes::Bytes::from(bytes)).await.context("send frame")
}

pub async fn recv<T, M>(conn: &mut Conn<T>) -> Result<Option<M>>
where
    T: AsyncRead + AsyncWrite + Unpin,
    M: DeserializeOwned,
{
    match conn.next().await {
        None => Ok(None),
        Some(frame) => Ok(Some(serde_json::from_slice(&frame.context("read frame")?)?)),
    }
}

/// After `ExecAttach` is accepted, frames are raw bytes: one tag byte, then payload.
/// Both ways: terminal bytes.
pub const EXEC_DATA: u8 = 0;
/// Web → agent: new size, cols and rows as two big-endian u16.
pub const EXEC_RESIZE: u8 = 1;
/// Agent → web: the shell ended; payload is its exit code as text.
pub const EXEC_EXIT: u8 = 2;

/// File streams (`FsRead` / `FsWrite`): data, end of data, or an error message.
pub const STREAM_DATA: u8 = 0;
pub const STREAM_END: u8 = 2;
pub const STREAM_ERROR: u8 = 3;

pub async fn send_raw<T>(conn: &mut Conn<T>, tag: u8, data: &[u8]) -> Result<()>
where
    T: AsyncRead + AsyncWrite + Unpin,
{
    let mut b = Vec::with_capacity(data.len() + 1);
    b.push(tag);
    b.extend_from_slice(data);
    conn.send(bytes::Bytes::from(b)).await.context("send frame")
}

/// Next raw frame as (tag, payload); None when the peer closed.
pub async fn recv_raw<T>(conn: &mut Conn<T>) -> Result<Option<(u8, Vec<u8>)>>
where
    T: AsyncRead + AsyncWrite + Unpin,
{
    match conn.next().await {
        None => Ok(None),
        Some(f) => {
            let f = f.context("read frame")?;
            Ok(f.split_first().map(|(t, d)| (*t, d.to_vec())))
        }
    }
}

/// One-shot client call: connect, send a request, read the response.
pub async fn call(socket: &str, req: &Request) -> Result<Response> {
    let stream = tokio::net::UnixStream::connect(socket)
        .await
        .with_context(|| format!("connect to agent at {socket}"))?;
    let mut conn = framed(stream);
    send(&mut conn, req).await?;
    match recv(&mut conn).await? {
        Some(resp) => Ok(resp),
        None => bail!("agent closed the connection"),
    }
}
