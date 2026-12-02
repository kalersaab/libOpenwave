use crate::video::h264::avc::{avc1_to_annex_b, parse_avcc};

use super::types::{AvcConfig, MkvCodec};
use super::{MkvError, MkvResult};

pub fn codec_from_id(codec_id: &str) -> MkvCodec {
    let codec_id = codec_id.trim();

    match codec_id {
        "V_MPEG4/ISO/AVC" => MkvCodec::Avc,
        "V_MPEGH/ISO/HEVC" => MkvCodec::Hevc,
        "V_VP8" => MkvCodec::Vp8,
        "V_VP9" => MkvCodec::Vp9,
        "V_AV1" => MkvCodec::Av1,
        "V_MPEG2" => MkvCodec::Mpeg2,
        "V_MPEG4/ISO/SP" | "V_MPEG4/ISO/ASP" | "V_MPEG4/ISO/AP" => MkvCodec::Mpeg4,
        "V_THEORA" => MkvCodec::Theora,
        "A_OPUS" => MkvCodec::Opus,
        "A_VORBIS" => MkvCodec::Vorbis,
        "A_FLAC" => MkvCodec::Flac,
        "A_MPEG/L3" => MkvCodec::Mp3,
        "A_AC3" => MkvCodec::Ac3,
        "A_EAC3" => MkvCodec::Eac3,
        "S_TEXT/UTF8" | "S_TEXT/ASCII" => MkvCodec::SubRip,
        "S_TEXT/ASS" | "S_TEXT/SSA" | "S_ASS" | "S_SSA" => MkvCodec::Ass,
        "S_TEXT/WEBVTT" => MkvCodec::WebVtt,
        "S_HDMV/PGS" => MkvCodec::Pgs,
        "S_VOBSUB" | "S_VOBSUB/ZLIB" => MkvCodec::VobSub,
        _ if codec_id.starts_with("A_AAC") => MkvCodec::Aac,
        _ if codec_id.starts_with("A_DTS") => MkvCodec::Dts,
        _ if codec_id.starts_with("A_PCM") || codec_id == "A_MS/ACM" => MkvCodec::Pcm,
        _ => MkvCodec::Unknown,
    }
}

/// Parse an AVCDecoderConfigurationRecord stored in `CodecPrivate`.
pub fn parse_avc_config(codec_private: &[u8]) -> MkvResult<AvcConfig> {
    if codec_private.len() < 7 {
        return Err(MkvError::InvalidFormat(
            "AVC configuration is shorter than 7 bytes",
        ));
    }

    let (parameter_sets, nal_length_size) = parse_avcc(codec_private)
        .map_err(|_| MkvError::InvalidFormat("invalid AVC configuration"))?;

    if !(1..=4).contains(&nal_length_size) {
        return Err(MkvError::InvalidFormat("invalid AVC NAL length field size"));
    }

    Ok(AvcConfig {
        configuration_version: codec_private[0],
        profile: codec_private[1],
        profile_compatibility: codec_private[2],
        level: codec_private[3],
        nal_length_size,
        parameter_sets,
    })
}

pub fn is_annex_b(data: &[u8]) -> bool {
    data.starts_with(&[0, 0, 0, 1]) || data.starts_with(&[0, 0, 1])
}

pub fn h264_sample_to_annex_b(sample: &[u8], config: &AvcConfig) -> MkvResult<Vec<u8>> {
    if is_annex_b(sample) {
        return Ok(sample.to_vec());
    }

    avc1_to_annex_b(sample, config.nal_length_size, true, &config.parameter_sets)
        .map_err(|_| MkvError::InvalidFormat("invalid length-prefixed H.264 sample"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_avcc() -> Vec<u8> {
        vec![
            0x01, 0x64, 0x00, 0x1F, 0xFF, 0xE1, 0x00, 0x04, 0x67, 0x64, 0x00, 0x1F, 0x01, 0x00,
            0x02, 0x68, 0xEB,
        ]
    }

    #[test]
    fn identifies_codecs() {
        assert_eq!(codec_from_id("V_MPEG4/ISO/AVC"), MkvCodec::Avc);
        assert_eq!(codec_from_id("A_AAC/MPEG4/LC"), MkvCodec::Aac);
        assert_eq!(codec_from_id("S_TEXT/UTF8"), MkvCodec::SubRip);
        assert_eq!(codec_from_id("V_UNKNOWN"), MkvCodec::Unknown);
    }

    #[test]
    fn parses_avc_configuration() {
        let config = parse_avc_config(&test_avcc()).unwrap();

        assert_eq!(config.configuration_version, 1);
        assert_eq!(config.profile, 0x64);
        assert_eq!(config.profile_compatibility, 0);
        assert_eq!(config.level, 0x1F);
        assert_eq!(config.nal_length_size, 4);
        assert_eq!(&config.parameter_sets[..4], &[0, 0, 0, 1]);
    }

    #[test]
    fn rejects_short_avc_configuration() {
        assert!(parse_avc_config(&[0x01, 0x64]).is_err());
    }

    #[test]
    fn converts_length_prefixed_samples() {
        let config = parse_avc_config(&test_avcc()).unwrap();
        let sample = [0x00, 0x00, 0x00, 0x03, 0x65, 0x88, 0x84];

        let annex_b = h264_sample_to_annex_b(&sample, &config).unwrap();

        assert!(annex_b.starts_with(&config.parameter_sets));
        assert!(annex_b.ends_with(&[0, 0, 0, 1, 0x65, 0x88, 0x84]));
    }

    #[test]
    fn leaves_annex_b_samples_unchanged() {
        let config = parse_avc_config(&test_avcc()).unwrap();
        let sample = [0x00, 0x00, 0x00, 0x01, 0x65, 0x88, 0x84];

        assert_eq!(h264_sample_to_annex_b(&sample, &config).unwrap(), sample);
    }
}
