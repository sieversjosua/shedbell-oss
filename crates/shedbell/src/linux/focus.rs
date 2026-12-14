//! Saved-login filling stays unavailable until Linux can verify a secure field through AT-SPI.
//! In particular, never guess a field's kind from its window title.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Field {
    Password,
    Text,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Focus {
    pub field: Option<Field>,
    pub site: Option<String>,
}

pub fn read(_pid: i32) -> Focus {
    Focus::default()
}
