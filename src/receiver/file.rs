//! Graphite lines read from a file once at start-up.

use tokio::io::{AsyncBufReadExt, BufReader};

use super::{Publisher, receiver_error};
use crate::{Error, channel::CHUNK};

/// Lines are read and sent a chunk at a time, so a large file is never held
/// whole and the uploaders set the pace.
pub(super) async fn read(path: String, publisher: Publisher) -> Result<(), Error> {
    let error = receiver_error("file", &path);
    let file = tokio::fs::File::open(&path).await.map_err(&error)?;
    let mut reader = BufReader::with_capacity(64 * 1024, file);
    let (mut line, mut text, mut lines) = (Vec::new(), String::new(), 0);
    loop {
        line.clear();
        let read = reader.read_until(b'\n', &mut line).await.map_err(&error)?;
        if read > 0 {
            text.push_str(&String::from_utf8_lossy(&line));
            lines += 1;
        }
        if read == 0 || lines == CHUNK {
            publisher.publish_graphite(&text).await;
            text.clear();
            lines = 0;
        }
        if read == 0 {
            break;
        }
    }
    tracing::info!(receiver = "file", %path, "file read");
    Ok(())
}
