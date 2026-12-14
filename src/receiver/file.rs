//! Graphite lines read from a file once at start-up.

use super::{Publisher, receiver_error};
use crate::Error;

pub(super) async fn read(path: String, publisher: Publisher) -> Result<(), Error> {
    let text = tokio::fs::read(&path)
        .await
        .map_err(receiver_error("file", &path))?;
    publisher.publish_graphite(&String::from_utf8_lossy(&text));
    tracing::info!(receiver = "file", %path, "file read");
    Ok(())
}
