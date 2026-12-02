pub mod codecs;
pub mod ebml;
pub mod lacing;
pub mod reader;
pub mod schema;
pub mod types;

pub use reader::{MkvPacketIter, MkvReader};
pub use types::{AvcConfig, MkvCodec, MkvInfo, MkvSample, MkvSampleTiming, MkvTrack, MkvTrackType};

use std::io;

#[derive(Debug)]
pub enum MkvError {
    Io(io::Error),
    InvalidEbml(&'static str),
    InvalidFormat(&'static str),
    UnsupportedFeature(&'static str),
    MissingElement(&'static str),
    UnexpectedEof,
}

impl std::fmt::Display for MkvError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MkvError::Io(e) => write!(f, "MKV I/O error: {e}"),
            MkvError::InvalidEbml(msg) => write!(f, "MKV invalid EBML: {msg}"),
            MkvError::InvalidFormat(msg) => write!(f, "MKV invalid format: {msg}"),
            MkvError::UnsupportedFeature(msg) => write!(f, "MKV unsupported feature: {msg}"),
            MkvError::MissingElement(name) => write!(f, "MKV missing required element: {name}"),
            MkvError::UnexpectedEof => write!(f, "MKV unexpected end of file"),
        }
    }
}

impl std::error::Error for MkvError {}

impl From<io::Error> for MkvError {
    fn from(e: io::Error) -> Self {
        if e.kind() == io::ErrorKind::UnexpectedEof {
            MkvError::UnexpectedEof
        } else {
            MkvError::Io(e)
        }
    }
}

pub type MkvResult<T> = Result<T, MkvError>;
