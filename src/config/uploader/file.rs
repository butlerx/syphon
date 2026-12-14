//! Appending to a file: `[[uploader.file]]`.

use serde::{Deserialize, Serialize};

use super::{enabled, match_all};

/// An uploader that appends to a file.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct FileUploader {
    /// On unless set to false.
    #[serde(default = "enabled")]
    pub enabled: bool,
    /// File to append to. It's created if missing.
    pub path: String,
    /// Only metrics whose path matches this regex are written.
    #[serde(default = "match_all")]
    pub pattern: String,
}
