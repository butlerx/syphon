//! Append graphite lines to a file, created if missing.

use std::{io, sync::Arc};

use tokio::{fs::OpenOptions, io::AsyncWriteExt};

use super::Sink;
use crate::{format::graphite, metric::Metric};

pub(crate) struct File {
    path: String,
    file: Option<tokio::fs::File>,
}

impl File {
    pub(crate) fn new(path: String) -> Self {
        Self { path, file: None }
    }
}

impl Sink for File {
    async fn send(&mut self, batch: &[Arc<Metric>]) -> io::Result<()> {
        let mut file = match self.file.take() {
            Some(file) => file,
            None => {
                OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&self.path)
                    .await?
            }
        };
        file.write_all(graphite::lines(batch).as_bytes()).await?;
        file.flush().await?;
        self.file = Some(file);
        Ok(())
    }
}
