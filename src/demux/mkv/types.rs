use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MkvTrackType {
    Video,
    Audio,
    Complex,
    Logo,
    Subtitle,
    Button,
    Control,
    Metadata,
    Unknown,
}

impl MkvTrackType {
    pub fn from_u64(value: u64) -> Self {
        match value {
            1 => Self::Video,
            2 => Self::Audio,
            3 => Self::Complex,
            0x10 => Self::Logo,
            0x11 => Self::Subtitle,
            0x12 => Self::Button,
            0x20 => Self::Control,
            0x21 => Self::Metadata,
            _ => Self::Unknown,
        }
    }

    pub fn is_video(self) -> bool {
        matches!(self, Self::Video | Self::Complex | Self::Logo)
    }

    pub fn is_audio(self) -> bool {
        matches!(self, Self::Audio)
    }

    pub fn is_subtitle(self) -> bool {
        matches!(self, Self::Subtitle)
    }
}

impl fmt::Display for MkvTrackType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            Self::Video => "video",
            Self::Audio => "audio",
            Self::Complex => "complex",
            Self::Logo => "logo",
            Self::Subtitle => "subtitle",
            Self::Button => "button",
            Self::Control => "control",
            Self::Metadata => "metadata",
            Self::Unknown => "unknown",
        };
        f.write_str(name)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MkvCodec {
    Avc,
    Hevc,
    Vp8,
    Vp9,
    Av1,
    Mpeg2,
    Mpeg4,
    Theora,
    Aac,
    Opus,
    Vorbis,
    Flac,
    Mp3,
    Ac3,
    Eac3,
    Dts,
    Pcm,
    SubRip,
    Ass,
    WebVtt,
    Pgs,
    VobSub,
    Unknown,
}

impl MkvCodec {
    pub fn is_video(self) -> bool {
        matches!(
            self,
            Self::Avc
                | Self::Hevc
                | Self::Vp8
                | Self::Vp9
                | Self::Av1
                | Self::Mpeg2
                | Self::Mpeg4
                | Self::Theora
        )
    }

    pub fn is_audio(self) -> bool {
        matches!(
            self,
            Self::Aac
                | Self::Opus
                | Self::Vorbis
                | Self::Flac
                | Self::Mp3
                | Self::Ac3
                | Self::Eac3
                | Self::Dts
                | Self::Pcm
        )
    }

    pub fn is_subtitle(self) -> bool {
        matches!(
            self,
            Self::SubRip | Self::Ass | Self::WebVtt | Self::Pgs | Self::VobSub
        )
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Avc => "H.264/AVC",
            Self::Hevc => "H.265/HEVC",
            Self::Vp8 => "VP8",
            Self::Vp9 => "VP9",
            Self::Av1 => "AV1",
            Self::Mpeg2 => "MPEG-2",
            Self::Mpeg4 => "MPEG-4 Part 2",
            Self::Theora => "Theora",
            Self::Aac => "AAC",
            Self::Opus => "Opus",
            Self::Vorbis => "Vorbis",
            Self::Flac => "FLAC",
            Self::Mp3 => "MP3",
            Self::Ac3 => "AC-3",
            Self::Eac3 => "E-AC-3",
            Self::Dts => "DTS",
            Self::Pcm => "PCM",
            Self::SubRip => "SubRip",
            Self::Ass => "ASS/SSA",
            Self::WebVtt => "WebVTT",
            Self::Pgs => "PGS",
            Self::VobSub => "VobSub",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AvcConfig {
    pub configuration_version: u8,
    pub profile: u8,
    pub profile_compatibility: u8,
    pub level: u8,
    pub nal_length_size: u8,
    pub parameter_sets: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct MkvInfo {
    pub timestamp_scale: u64,
    pub duration: Option<u64>,
    pub muxing_app: Option<String>,
    pub writing_app: Option<String>,
    pub title: Option<String>,
    pub segment_uid: Option<Vec<u8>>,
    pub doc_type: Option<String>,
}

impl Default for MkvInfo {
    fn default() -> Self {
        Self {
            timestamp_scale: 1_000_000,
            duration: None,
            muxing_app: None,
            writing_app: None,
            title: None,
            segment_uid: None,
            doc_type: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct MkvTrack {
    pub track_id: u32,
    pub track_uid: u64,
    pub track_type: MkvTrackType,
    pub codec_id: String,
    pub codec: MkvCodec,
    pub codec_private_data: Vec<u8>,
    pub avc_config: Option<AvcConfig>,
    pub codec_delay: u64,
    pub default_duration: Option<u64>,
    pub language: String,
    pub name: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub display_width: Option<u32>,
    pub display_height: Option<u32>,
    pub sample_rate: Option<f64>,
    pub output_sample_rate: Option<f64>,
    pub channels: Option<u16>,
    pub bit_depth: Option<u32>,
    pub track_timestamp_scale: f64,
    pub seek_pre_roll: u64,
    pub is_default: bool,
    pub is_forced: bool,
    pub timescale: u32,
}

impl MkvTrack {
    pub fn is_video(&self) -> bool {
        self.track_type.is_video()
    }

    pub fn is_audio(&self) -> bool {
        self.track_type.is_audio()
    }

    pub fn is_subtitle(&self) -> bool {
        self.track_type.is_subtitle()
    }
}

#[derive(Debug, Clone)]
pub struct MkvSample {
    pub data: Vec<u8>,
    pub timestamp: u64,
    pub dts: u64,
    pub pts: i64,
    pub duration: u64,
    pub is_keyframe: bool,
    pub track_id: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MkvSampleTiming {
    pub dts: u64,
    pub pts: i64,
    pub duration: u64,
    pub is_keyframe: bool,
}
