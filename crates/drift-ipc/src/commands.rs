use crate::{BrowserReply, BrowserRequest, read_frame, write_frame};
use drift_core::schedule::ScheduleRequest;
use drift_core::{Action, CategoryRule, WebDavResource, deep_link::OpenRequest};
use serde::{Deserialize, Serialize};
use std::{
    io::{self, Read, Write},
    path::PathBuf,
};

pub const MAX_MESSAGE: usize = 1024 * 1024;
pub const SOCKET: &str = "commands.sock";

#[derive(Deserialize, Serialize)]
#[serde(tag = "command", rename_all = "snake_case")]
pub enum Command {
    Open {
        request: OpenRequest,
    },
    InspectSftpHost {
        address: String,
        fingerprint: Option<String>,
    },
    SetSiteHeaders {
        address: String,
        headers: Option<zeroize::Zeroizing<String>>,
    },
    ListFtp {
        address: String,
    },
    ListWebDav {
        address: String,
    },
    Browser {
        request: BrowserRequest,
    },
    Add {
        links: Vec<String>,
        folder: Option<PathBuf>,
        queue: Option<String>,
        #[serde(default)]
        mirrors: Vec<String>,
        later: bool,
        checksum: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        video_height: Option<u16>,
    },
    SaveSchedule {
        request: ScheduleRequest,
    },
    RemoveSchedule {
        name: String,
    },
    SaveCategory {
        rule: CategoryRule,
    },
    SaveQueue {
        name: String,
        folder: Option<PathBuf>,
        active: Option<usize>,
    },
    Act {
        ids: Vec<String>,
        action: Action,
        all: bool,
    },
    MoveToQueue {
        ids: Vec<String>,
        queue: String,
    },
    SetJobSpeed {
        id: String,
        kib_per_second: u64,
    },
}

#[derive(Default, Deserialize, Serialize)]
pub struct Reply {
    pub ids: Vec<String>,
    pub code: u8,
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser: Option<BrowserReply>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resources: Vec<WebDavResource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
}

impl Reply {
    pub fn error(code: u8, message: impl Into<String>) -> Self {
        Self {
            code,
            error: Some(message.into()),
            ..Self::default()
        }
    }
}

pub fn read_command_frame<T: serde::de::DeserializeOwned>(source: impl Read) -> io::Result<T> {
    read_frame(source, MAX_MESSAGE, u32::from_le_bytes)
}

pub fn write_command_frame(destination: impl Write, value: &impl Serialize) -> io::Result<()> {
    write_frame(destination, value, MAX_MESSAGE, u32::to_le_bytes)
}
