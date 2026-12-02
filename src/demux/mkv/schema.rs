pub const EBML: u32 = 0x1A45_DFA3;
pub const EBML_VERSION: u32 = 0x4286;
pub const EBML_READ_VERSION: u32 = 0x42F7;
pub const EBML_MAX_ID_LENGTH: u32 = 0x42F2;
pub const EBML_MAX_SIZE_LENGTH: u32 = 0x42F3;
pub const DOC_TYPE: u32 = 0x4282;
pub const DOC_TYPE_VERSION: u32 = 0x4287;
pub const DOC_TYPE_READ_VERSION: u32 = 0x4285;

pub const VOID: u32 = 0xEC;
pub const CRC32: u32 = 0xBF;
pub const SEGMENT: u32 = 0x1853_8067;
pub const SEEK_HEAD: u32 = 0x114D_9B74;
pub const INFO: u32 = 0x1549_A966;
pub const TRACKS: u32 = 0x1654_AE6B;
pub const CLUSTER: u32 = 0x1F43_B675;
pub const CUES: u32 = 0x1C53_BB6B;
pub const ATTACHMENTS: u32 = 0x1941_A469;
pub const CHAPTERS: u32 = 0x1043_A770;
pub const TAGS: u32 = 0x1254_C367;

pub const TIMESTAMP_SCALE: u32 = 0x002A_D7B1;
pub const DURATION: u32 = 0x4489;
pub const MUXING_APP: u32 = 0x4D80;
pub const WRITING_APP: u32 = 0x5741;
pub const TITLE: u32 = 0x7BA9;
pub const SEGMENT_UID: u32 = 0x73A4;

pub const TRACK_ENTRY: u32 = 0xAE;
pub const TRACK_NUMBER: u32 = 0xD7;
pub const TRACK_UID: u32 = 0x73C5;
pub const TRACK_TYPE: u32 = 0x83;
pub const FLAG_ENABLED: u32 = 0xB9;
pub const FLAG_DEFAULT: u32 = 0x88;
pub const FLAG_FORCED: u32 = 0x55AA;
pub const FLAG_LACING: u32 = 0x9C;
pub const CODEC_ID: u32 = 0x86;
pub const CODEC_PRIVATE: u32 = 0x63A2;
pub const CODEC_NAME: u32 = 0x0025_8688;
pub const CODEC_DELAY: u32 = 0x56AA;
pub const SEEK_PRE_ROLL: u32 = 0x56BB;
pub const DEFAULT_DURATION: u32 = 0x0023_E383;
pub const TRACK_TIMESTAMP_SCALE: u32 = 0x0023_314F;
pub const LANGUAGE: u32 = 0x0022_B59C;
pub const LANGUAGE_BCP47: u32 = 0x0022_B59D;
pub const NAME: u32 = 0x536E;
pub const VIDEO: u32 = 0xE0;
pub const AUDIO: u32 = 0xE1;

pub const PIXEL_WIDTH: u32 = 0xB0;
pub const PIXEL_HEIGHT: u32 = 0xBA;
pub const DISPLAY_WIDTH: u32 = 0x54B0;
pub const DISPLAY_HEIGHT: u32 = 0x54BA;

pub const SAMPLING_FREQUENCY: u32 = 0xB5;
pub const OUTPUT_SAMPLING_FREQUENCY: u32 = 0x78B5;
pub const CHANNELS: u32 = 0x9F;
pub const BIT_DEPTH: u32 = 0x6264;

pub const TIMESTAMP: u32 = 0xE7;
pub const SIMPLE_BLOCK: u32 = 0xA3;
pub const BLOCK_GROUP: u32 = 0xA0;
pub const POSITION: u32 = 0xA7;
pub const PREV_SIZE: u32 = 0xAB;
pub const ENCRYPTED_BLOCK: u32 = 0xAF;

pub const BLOCK: u32 = 0xA1;
pub const BLOCK_DURATION: u32 = 0x9B;
pub const REFERENCE_BLOCK: u32 = 0xFB;
pub fn is_segment_child(id: u32) -> bool {
    matches!(
        id,
        SEEK_HEAD | INFO | TRACKS | CLUSTER | CUES | ATTACHMENTS | CHAPTERS | TAGS | SEGMENT
    )
}

pub fn is_cluster_child(id: u32) -> bool {
    matches!(
        id,
        TIMESTAMP
            | SIMPLE_BLOCK
            | BLOCK_GROUP
            | POSITION
            | PREV_SIZE
            | ENCRYPTED_BLOCK
            | VOID
            | CRC32
    )
}

pub fn is_global(id: u32) -> bool {
    matches!(id, VOID | CRC32)
}

pub fn element_name(id: u32) -> &'static str {
    match id {
        EBML => "EBML",
        SEGMENT => "Segment",
        INFO => "Info",
        TRACKS => "Tracks",
        CLUSTER => "Cluster",
        TRACK_ENTRY => "TrackEntry",
        SIMPLE_BLOCK => "SimpleBlock",
        BLOCK_GROUP => "BlockGroup",
        BLOCK => "Block",
        TIMESTAMP => "Timestamp",
        VOID => "Void",
        CRC32 => "CRC-32",
        _ => "unknown element",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segment_children_are_recognized() {
        assert!(is_segment_child(INFO));
        assert!(is_segment_child(TRACKS));
        assert!(is_segment_child(CLUSTER));
        assert!(!is_segment_child(SIMPLE_BLOCK));
        assert!(!is_segment_child(VOID));
    }

    #[test]
    fn cluster_children_are_recognized() {
        assert!(is_cluster_child(TIMESTAMP));
        assert!(is_cluster_child(SIMPLE_BLOCK));
        assert!(is_cluster_child(BLOCK_GROUP));
        assert!(is_cluster_child(VOID));
        assert!(!is_cluster_child(INFO));
    }
}
