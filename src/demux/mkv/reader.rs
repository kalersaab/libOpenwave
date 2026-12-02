use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};

use super::codecs::{codec_from_id, parse_avc_config};
use super::ebml::{ElementHeader, read_binary, read_float, read_header, read_string, read_uint};
use super::lacing::{BlockStructure, parse_block_prefix};
use super::schema::*;
use super::types::{MkvInfo, MkvSample, MkvSampleTiming, MkvTrack, MkvTrackType};
use super::{MkvError, MkvResult};

#[derive(Debug, Clone, Copy)]
struct ClusterRange {
    data_pos: u64,
    end: u64,
}

#[derive(Debug, Clone, Copy)]
struct RawSample {
    track_id: u32,
    offset: u64,
    size: u64,
    pts: i64,
    duration: u64,
    is_keyframe: bool,
}

#[derive(Default)]
struct VideoInfo {
    pixel_width: Option<u32>,
    pixel_height: Option<u32>,
    display_width: Option<u32>,
    display_height: Option<u32>,
}

#[derive(Default)]
struct AudioInfo {
    sampling_frequency: Option<f64>,
    output_sampling_frequency: Option<f64>,
    channels: Option<u16>,
    bit_depth: Option<u32>,
}

struct MetadataScan {
    info: MkvInfo,
    tracks: Vec<MkvTrack>,
    clusters: Vec<ClusterRange>,
}

pub struct MkvReader<R: Read + Seek> {
    reader: R,
    file_size: u64,
    info: MkvInfo,
    tracks: Vec<MkvTrack>,
    track_lookup: HashMap<u32, usize>,
    samples: Vec<RawSample>,
    track_samples: HashMap<u32, Vec<usize>>,
    cluster_count: usize,
}

impl<R: Read + Seek> MkvReader<R> {
    pub fn new(mut reader: R) -> MkvResult<Self> {
        let file_size = reader.seek(SeekFrom::End(0))?;
        reader.seek(SeekFrom::Start(0))?;

        let MetadataScan {
            info,
            tracks,
            clusters,
        } = scan_metadata(&mut reader, file_size)?;

        if tracks.is_empty() {
            return Err(MkvError::MissingElement("Tracks/TrackEntry"));
        }

        let mut track_lookup = HashMap::with_capacity(tracks.len());
        for (index, track) in tracks.iter().enumerate() {
            if track_lookup.insert(track.track_id, index).is_some() {
                return Err(MkvError::InvalidFormat("duplicate track number"));
            }
        }

        let cluster_count = clusters.len();
        let mut this = Self {
            reader,
            file_size,
            info,
            tracks,
            track_lookup,
            samples: Vec::new(),
            track_samples: HashMap::new(),
            cluster_count,
        };

        for cluster in clusters {
            this.index_cluster(cluster)?;
        }

        Ok(this)
    }

    pub fn info(&self) -> &MkvInfo {
        &self.info
    }

    pub fn tracks(&self) -> &[MkvTrack] {
        &self.tracks
    }

    pub fn track(&self, track_id: u32) -> Option<&MkvTrack> {
        self.track_lookup
            .get(&track_id)
            .map(|&index| &self.tracks[index])
    }

    pub fn sample_count(&self, track_id: u32) -> Option<usize> {
        self.track_samples.get(&track_id).map(Vec::len)
    }

    pub fn cluster_count(&self) -> usize {
        self.cluster_count
    }

    pub fn file_size(&self) -> u64 {
        self.file_size
    }

    pub fn sample_timing(&self, track_id: u32, sample_index: u32) -> MkvResult<MkvSampleTiming> {
        let sample = self.raw_sample(track_id, sample_index)?;

        Ok(MkvSampleTiming {
            dts: sample.pts.max(0) as u64,
            pts: sample.pts,
            duration: sample.duration,
            is_keyframe: sample.is_keyframe,
        })
    }

    pub fn read_sample(&mut self, track_id: u32, sample_index: u32) -> MkvResult<MkvSample> {
        let sample = *self.raw_sample(track_id, sample_index)?;
        self.read_raw_sample(sample)
    }

    pub fn packets(&mut self) -> MkvPacketIter<'_, R> {
        MkvPacketIter {
            reader: self,
            next_index: 0,
        }
    }

    fn raw_sample(&self, track_id: u32, sample_index: u32) -> MkvResult<&RawSample> {
        let indices = self
            .track_samples
            .get(&track_id)
            .ok_or(MkvError::InvalidFormat("invalid track ID"))?;
        let global_index = *indices
            .get(sample_index as usize)
            .ok_or(MkvError::InvalidFormat("sample index out of bounds"))?;

        self.samples
            .get(global_index)
            .ok_or(MkvError::InvalidFormat("invalid sample index"))
    }

    fn read_raw_sample(&mut self, sample: RawSample) -> MkvResult<MkvSample> {
        let size = usize::try_from(sample.size)
            .map_err(|_| MkvError::InvalidFormat("sample is too large"))?;
        let end = sample
            .offset
            .checked_add(sample.size)
            .ok_or(MkvError::InvalidFormat("sample byte range overflow"))?;
        if end > self.file_size {
            return Err(MkvError::InvalidFormat("sample extends beyond file"));
        }

        self.reader.seek(SeekFrom::Start(sample.offset))?;
        let mut data = vec![0u8; size];
        self.reader.read_exact(&mut data)?;

        Ok(MkvSample {
            data,
            timestamp: sample.pts.max(0) as u64,
            dts: sample.pts.max(0) as u64,
            pts: sample.pts,
            duration: sample.duration,
            is_keyframe: sample.is_keyframe,
            track_id: sample.track_id,
        })
    }

    fn index_cluster(&mut self, cluster: ClusterRange) -> MkvResult<()> {
        let mut pos = cluster.data_pos;
        let mut cluster_timestamp = 0u64;

        while pos.saturating_add(2) <= cluster.end {
            self.reader.seek(SeekFrom::Start(pos))?;
            let child = read_header(&mut self.reader)?;

            let child_end = match child.end() {
                Some(end) if end <= cluster.end => end,
                Some(_) => break,
                None => {
                    return Err(MkvError::InvalidEbml(
                        "unknown-size element inside a cluster",
                    ));
                }
            };

            match child.id {
                TIMESTAMP => {
                    cluster_timestamp = uint_element(&mut self.reader, &child)?;
                }
                SIMPLE_BLOCK => {
                    let block_size = child
                        .data_size
                        .ok_or(MkvError::InvalidEbml("SimpleBlock has an unknown size"))?;
                    let structure = self.read_block_structure(child.data_pos(), block_size)?;
                    let is_video = self.block_track_is_video(structure.track_number)?;
                    let is_keyframe = if is_video {
                        structure.flags & 0x80 != 0
                    } else {
                        true
                    };

                    self.push_block_samples(
                        child.data_pos(),
                        structure,
                        cluster_timestamp,
                        None,
                        is_keyframe,
                    )?;
                }
                BLOCK_GROUP => {
                    let (block, block_duration, has_reference) =
                        parse_block_group(&mut self.reader, &child, child_end)?;

                    if let Some((block_pos, block_size)) = block {
                        let structure = self.read_block_structure(block_pos, block_size)?;
                        let is_video = self.block_track_is_video(structure.track_number)?;
                        let is_keyframe = if is_video { !has_reference } else { true };

                        self.push_block_samples(
                            block_pos,
                            structure,
                            cluster_timestamp,
                            block_duration,
                            is_keyframe,
                        )?;
                    }
                }
                _ => {}
            }

            pos = child_end;
        }

        Ok(())
    }

    fn block_track_is_video(&self, track_number: u32) -> MkvResult<bool> {
        let track_index = *self
            .track_lookup
            .get(&track_number)
            .ok_or(MkvError::InvalidFormat("block references an unknown track"))?;
        Ok(self.tracks[track_index].is_video())
    }

    fn read_block_structure(&mut self, offset: u64, size: u64) -> MkvResult<BlockStructure> {
        if size == 0 {
            return Err(MkvError::InvalidFormat("block is empty"));
        }

        let end = offset
            .checked_add(size)
            .ok_or(MkvError::InvalidFormat("block byte range overflow"))?;
        if end > self.file_size {
            return Err(MkvError::InvalidFormat("block extends beyond file"));
        }

        const MAX_PREFIX: u64 = 65_536;
        let max_prefix = size.min(MAX_PREFIX);
        let mut prefix_size = size.min(64);

        loop {
            self.reader.seek(SeekFrom::Start(offset))?;
            let mut prefix = vec![0u8; prefix_size as usize];
            self.reader.read_exact(&mut prefix)?;

            match parse_block_prefix(&prefix, size)? {
                Some(structure) => return Ok(structure),
                None if prefix_size >= max_prefix => {
                    return Err(MkvError::InvalidFormat(
                        "block lace header is too large to parse",
                    ));
                }
                None => {
                    prefix_size = (prefix_size.saturating_mul(4)).min(max_prefix);
                }
            }
        }
    }

    fn push_block_samples(
        &mut self,
        block_offset: u64,
        structure: BlockStructure,
        cluster_timestamp: u64,
        block_duration: Option<u64>,
        is_keyframe: bool,
    ) -> MkvResult<()> {
        let track_index = *self
            .track_lookup
            .get(&structure.track_number)
            .ok_or(MkvError::InvalidFormat("block references an unknown track"))?;

        let frame_count = structure.frames.len() as u64;
        if frame_count == 0 {
            return Err(MkvError::InvalidFormat("block contains no frames"));
        }

        let (track_id, track_scale, codec_delay, default_duration) = {
            let track = &self.tracks[track_index];
            (
                track.track_id,
                track.track_timestamp_scale,
                track.codec_delay,
                track.default_duration,
            )
        };

        let timestamp_scale = self.info.timestamp_scale as f64;
        let track_tick_ns = timestamp_scale * track_scale;
        let cluster_ticks = (cluster_timestamp as f64 * track_scale).round();
        let base_ticks = cluster_ticks + f64::from(structure.relative_timestamp);
        let base_pts = (base_ticks * timestamp_scale).round() as i64 - codec_delay as i64;

        let total_duration = if let Some(duration) = block_duration {
            (duration as f64 * track_tick_ns).round() as u64
        } else if let Some(duration) = default_duration {
            duration.saturating_mul(frame_count)
        } else {
            0
        };

        let mut accumulated = 0u64;
        let mut previous_end = 0u64;

        for span in &structure.frames {
            accumulated = accumulated.saturating_add(total_duration);
            let frame_end = accumulated / frame_count;
            let duration = frame_end.saturating_sub(previous_end);
            let frame_offset = i64::try_from(previous_end).unwrap_or(i64::MAX);

            let global_index = self.samples.len();
            self.samples.push(RawSample {
                track_id,
                offset: block_offset.saturating_add(span.offset),
                size: span.size,
                pts: base_pts.saturating_add(frame_offset),
                duration,
                is_keyframe,
            });
            self.track_samples
                .entry(track_id)
                .or_default()
                .push(global_index);

            previous_end = frame_end;
        }

        Ok(())
    }
}

pub struct MkvPacketIter<'a, R: Read + Seek> {
    reader: &'a mut MkvReader<R>,
    next_index: usize,
}

impl<R: Read + Seek> Iterator for MkvPacketIter<'_, R> {
    type Item = MkvResult<MkvSample>;

    fn next(&mut self) -> Option<Self::Item> {
        let sample = *self.reader.samples.get(self.next_index)?;
        self.next_index += 1;
        Some(self.reader.read_raw_sample(sample))
    }
}

fn scan_metadata<R: Read + Seek>(reader: &mut R, file_size: u64) -> MkvResult<MetadataScan> {
    let mut info = MkvInfo::default();
    let mut tracks = Vec::new();
    let mut clusters = Vec::new();
    let mut found_segment = false;
    let mut pos = 0u64;

    while pos.saturating_add(2) <= file_size {
        reader.seek(SeekFrom::Start(pos))?;
        let header = match read_header(reader) {
            Ok(header) => header,
            Err(MkvError::UnexpectedEof) => break,
            Err(error) => return Err(error),
        };

        match header.id {
            EBML => {
                let end = header
                    .end()
                    .ok_or(MkvError::InvalidEbml("EBML header has an unknown size"))?;
                if end > file_size {
                    return Err(MkvError::InvalidFormat("EBML header extends beyond file"));
                }
                info.doc_type = parse_ebml_header(reader, &header, end)?;
                pos = end;
            }
            SEGMENT => {
                let end = header.end().unwrap_or(file_size).min(file_size);
                scan_segment(reader, &header, end, &mut info, &mut tracks, &mut clusters)?;
                found_segment = true;
                break;
            }
            _ => {
                pos = header.end().unwrap_or(file_size);
            }
        }
    }

    if !found_segment {
        return Err(MkvError::MissingElement("Segment"));
    }

    Ok(MetadataScan {
        info,
        tracks,
        clusters,
    })
}

fn parse_ebml_header<R: Read + Seek>(
    reader: &mut R,
    header: &ElementHeader,
    end: u64,
) -> MkvResult<Option<String>> {
    let mut doc_type = None;
    let mut pos = header.data_pos();

    while pos.saturating_add(2) <= end {
        reader.seek(SeekFrom::Start(pos))?;
        let child = read_header(reader)?;
        let child_end = child.end().unwrap_or(end);

        if child.id == DOC_TYPE {
            doc_type = Some(string_element(reader, &child)?);
        }

        pos = child_end;
    }

    if let Some(doc_type) = &doc_type
        && !doc_type.eq_ignore_ascii_case("matroska")
        && !doc_type.eq_ignore_ascii_case("webm")
    {
        return Err(MkvError::UnsupportedFeature(
            "unsupported EBML document type",
        ));
    }

    Ok(doc_type)
}

fn scan_segment<R: Read + Seek>(
    reader: &mut R,
    header: &ElementHeader,
    end: u64,
    info: &mut MkvInfo,
    tracks: &mut Vec<MkvTrack>,
    clusters: &mut Vec<ClusterRange>,
) -> MkvResult<()> {
    let mut pos = header.data_pos();

    while pos.saturating_add(2) <= end {
        reader.seek(SeekFrom::Start(pos))?;
        let child = read_header(reader)?;

        let child_end = match child.end() {
            Some(child_end) if child_end <= end => child_end,
            Some(_) => break,
            None => find_unknown_master_end(reader, child.data_pos(), end)?,
        };

        match child.id {
            INFO => {
                let doc_type = info.doc_type.clone();
                *info = parse_info(reader, &child, child_end)?;
                info.doc_type = doc_type;
            }
            TRACKS => {
                tracks.extend(parse_tracks(reader, &child, child_end)?);
            }
            CLUSTER => {
                clusters.push(ClusterRange {
                    data_pos: child.data_pos(),
                    end: child_end,
                });
            }
            _ => {}
        }

        pos = child_end;
    }

    Ok(())
}

fn find_unknown_master_end<R: Read + Seek>(
    reader: &mut R,
    start: u64,
    limit: u64,
) -> MkvResult<u64> {
    let mut pos = start;

    while pos.saturating_add(2) <= limit {
        reader.seek(SeekFrom::Start(pos))?;
        let header = read_header(reader)?;

        if is_segment_child(header.id) && !is_global(header.id) {
            return Ok(pos);
        }

        let end = header
            .end()
            .ok_or(MkvError::InvalidEbml("nested unknown-size element"))?;
        if end > limit {
            return Ok(limit);
        }
        pos = end;
    }

    Ok(limit)
}

fn parse_info<R: Read + Seek>(
    reader: &mut R,
    header: &ElementHeader,
    end: u64,
) -> MkvResult<MkvInfo> {
    let mut info = MkvInfo::default();
    let mut duration_ticks = None;
    let mut pos = header.data_pos();

    while pos.saturating_add(2) <= end {
        reader.seek(SeekFrom::Start(pos))?;
        let child = read_header(reader)?;
        let child_end = child.end().unwrap_or(end);

        match child.id {
            TIMESTAMP_SCALE => info.timestamp_scale = uint_element(reader, &child)?,
            DURATION => duration_ticks = Some(float_element(reader, &child)?),
            MUXING_APP => info.muxing_app = Some(string_element(reader, &child)?),
            WRITING_APP => info.writing_app = Some(string_element(reader, &child)?),
            TITLE => info.title = Some(string_element(reader, &child)?),
            SEGMENT_UID => info.segment_uid = Some(binary_element(reader, &child)?),
            _ => {}
        }

        pos = child_end;
    }

    if info.timestamp_scale == 0 {
        return Err(MkvError::InvalidFormat("TimestampScale is zero"));
    }

    if let Some(ticks) = duration_ticks {
        if !ticks.is_finite() || ticks < 0.0 {
            return Err(MkvError::InvalidFormat("Duration is invalid"));
        }
        info.duration = Some((ticks * info.timestamp_scale as f64).round() as u64);
    }

    Ok(info)
}

fn parse_tracks<R: Read + Seek>(
    reader: &mut R,
    header: &ElementHeader,
    end: u64,
) -> MkvResult<Vec<MkvTrack>> {
    let mut tracks = Vec::new();
    let mut pos = header.data_pos();

    while pos.saturating_add(2) <= end {
        reader.seek(SeekFrom::Start(pos))?;
        let child = read_header(reader)?;
        let child_end = child.end().unwrap_or(end);

        if child.id == TRACK_ENTRY {
            tracks.push(parse_track_entry(reader, &child, child_end)?);
        }

        pos = child_end;
    }

    Ok(tracks)
}

fn parse_track_entry<R: Read + Seek>(
    reader: &mut R,
    header: &ElementHeader,
    end: u64,
) -> MkvResult<MkvTrack> {
    let mut track_number = None;
    let mut track_uid = None;
    let mut track_type = None;
    let mut codec_id = None;
    let mut codec_private = None;
    let mut codec_delay = None;
    let mut default_duration = None;
    let mut language = None;
    let mut language_bcp47 = None;
    let mut name = None;
    let mut track_timestamp_scale = None;
    let mut seek_pre_roll = None;
    let mut is_default = None;
    let mut is_forced = None;
    let mut video = None;
    let mut audio = None;
    let mut pos = header.data_pos();

    while pos.saturating_add(2) <= end {
        reader.seek(SeekFrom::Start(pos))?;
        let child = read_header(reader)?;
        let child_end = child.end().unwrap_or(end);

        match child.id {
            TRACK_NUMBER => track_number = Some(uint_element(reader, &child)?),
            TRACK_UID => track_uid = Some(uint_element(reader, &child)?),
            TRACK_TYPE => track_type = Some(uint_element(reader, &child)?),
            CODEC_ID => codec_id = Some(string_element(reader, &child)?),
            CODEC_PRIVATE => codec_private = Some(binary_element(reader, &child)?),
            CODEC_DELAY => codec_delay = Some(uint_element(reader, &child)?),
            DEFAULT_DURATION => default_duration = Some(uint_element(reader, &child)?),
            LANGUAGE => language = Some(string_element(reader, &child)?),
            LANGUAGE_BCP47 => language_bcp47 = Some(string_element(reader, &child)?),
            NAME => name = Some(string_element(reader, &child)?),
            TRACK_TIMESTAMP_SCALE => {
                track_timestamp_scale = Some(float_element(reader, &child)?);
            }
            SEEK_PRE_ROLL => seek_pre_roll = Some(uint_element(reader, &child)?),
            FLAG_DEFAULT => is_default = Some(uint_element(reader, &child)? != 0),
            FLAG_FORCED => is_forced = Some(uint_element(reader, &child)? != 0),
            VIDEO => video = Some(parse_video(reader, &child, child_end)?),
            AUDIO => audio = Some(parse_audio(reader, &child, child_end)?),
            _ => {}
        }

        pos = child_end;
    }

    let track_number = track_number.ok_or(MkvError::MissingElement("TrackNumber"))?;
    if track_number == 0 {
        return Err(MkvError::InvalidFormat("TrackNumber is zero"));
    }
    let track_id = u32::try_from(track_number)
        .map_err(|_| MkvError::InvalidFormat("TrackNumber is too large"))?;

    let codec_id = codec_id.ok_or(MkvError::MissingElement("CodecID"))?;
    if codec_id.is_empty() {
        return Err(MkvError::InvalidFormat("CodecID is empty"));
    }

    let codec = codec_from_id(&codec_id);
    let codec_private = codec_private.unwrap_or_default();
    let avc_config = if codec == super::types::MkvCodec::Avc {
        parse_avc_config(&codec_private).ok()
    } else {
        None
    };

    let track_type = match track_type {
        Some(value) => MkvTrackType::from_u64(value),
        None if codec.is_video() => MkvTrackType::Video,
        None if codec.is_audio() => MkvTrackType::Audio,
        None if codec.is_subtitle() => MkvTrackType::Subtitle,
        None => MkvTrackType::Unknown,
    };

    let language = language_bcp47
        .filter(|language| !language.is_empty())
        .or(language)
        .unwrap_or_else(|| "eng".to_string());

    let track_timestamp_scale = match track_timestamp_scale {
        Some(scale) if scale.is_finite() && scale > 0.0 => scale,
        Some(_) => return Err(MkvError::InvalidFormat("TrackTimestampScale is invalid")),
        None => 1.0,
    };

    let video = video.unwrap_or_default();
    let audio = audio.unwrap_or_default();

    Ok(MkvTrack {
        track_id,
        track_uid: track_uid.unwrap_or(track_number),
        track_type,
        codec_id,
        codec,
        codec_private_data: codec_private,
        avc_config,
        codec_delay: codec_delay.unwrap_or(0),
        default_duration,
        language,
        name,
        width: video.pixel_width,
        height: video.pixel_height,
        display_width: video.display_width,
        display_height: video.display_height,
        sample_rate: audio.sampling_frequency,
        output_sample_rate: audio.output_sampling_frequency,
        channels: audio.channels,
        bit_depth: audio.bit_depth,
        track_timestamp_scale,
        seek_pre_roll: seek_pre_roll.unwrap_or(0),
        is_default: is_default.unwrap_or(true),
        is_forced: is_forced.unwrap_or(false),
        timescale: 1_000_000_000,
    })
}

fn parse_video<R: Read + Seek>(
    reader: &mut R,
    header: &ElementHeader,
    end: u64,
) -> MkvResult<VideoInfo> {
    let mut info = VideoInfo::default();
    let mut pos = header.data_pos();

    while pos.saturating_add(2) <= end {
        reader.seek(SeekFrom::Start(pos))?;
        let child = read_header(reader)?;
        let child_end = child.end().unwrap_or(end);

        match child.id {
            PIXEL_WIDTH => info.pixel_width = Some(uint_to_u32(uint_element(reader, &child)?)?),
            PIXEL_HEIGHT => info.pixel_height = Some(uint_to_u32(uint_element(reader, &child)?)?),
            DISPLAY_WIDTH => info.display_width = Some(uint_to_u32(uint_element(reader, &child)?)?),
            DISPLAY_HEIGHT => {
                info.display_height = Some(uint_to_u32(uint_element(reader, &child)?)?);
            }
            _ => {}
        }

        pos = child_end;
    }

    Ok(info)
}

fn parse_audio<R: Read + Seek>(
    reader: &mut R,
    header: &ElementHeader,
    end: u64,
) -> MkvResult<AudioInfo> {
    let mut info = AudioInfo::default();
    let mut pos = header.data_pos();

    while pos.saturating_add(2) <= end {
        reader.seek(SeekFrom::Start(pos))?;
        let child = read_header(reader)?;
        let child_end = child.end().unwrap_or(end);

        match child.id {
            SAMPLING_FREQUENCY => info.sampling_frequency = Some(float_element(reader, &child)?),
            OUTPUT_SAMPLING_FREQUENCY => {
                info.output_sampling_frequency = Some(float_element(reader, &child)?);
            }
            CHANNELS => {
                let value = uint_element(reader, &child)?;
                info.channels = Some(
                    u16::try_from(value)
                        .map_err(|_| MkvError::InvalidFormat("channel count is too large"))?,
                );
            }
            BIT_DEPTH => info.bit_depth = Some(uint_to_u32(uint_element(reader, &child)?)?),
            _ => {}
        }

        pos = child_end;
    }

    Ok(info)
}

fn parse_block_group<R: Read + Seek>(
    reader: &mut R,
    header: &ElementHeader,
    end: u64,
) -> MkvResult<(Option<(u64, u64)>, Option<u64>, bool)> {
    let mut block = None;
    let mut duration = None;
    let mut has_reference = false;
    let mut pos = header.data_pos();

    while pos.saturating_add(2) <= end {
        reader.seek(SeekFrom::Start(pos))?;
        let child = read_header(reader)?;
        let child_end = child.end().unwrap_or(end);

        match child.id {
            BLOCK => {
                block = Some((
                    child.data_pos(),
                    child
                        .data_size
                        .ok_or(MkvError::InvalidEbml("Block has an unknown size"))?,
                ));
            }
            BLOCK_DURATION => duration = Some(uint_element(reader, &child)?),
            REFERENCE_BLOCK => {
                has_reference = true;
            }
            _ => {}
        }

        pos = child_end;
    }

    Ok((block, duration, has_reference))
}

fn uint_element<R: Read + Seek>(reader: &mut R, header: &ElementHeader) -> MkvResult<u64> {
    let size = header
        .data_size
        .ok_or(MkvError::InvalidEbml("integer element has an unknown size"))?;
    reader.seek(SeekFrom::Start(header.data_pos()))?;
    read_uint(reader, size)
}

fn float_element<R: Read + Seek>(reader: &mut R, header: &ElementHeader) -> MkvResult<f64> {
    let size = header
        .data_size
        .ok_or(MkvError::InvalidEbml("float element has an unknown size"))?;
    reader.seek(SeekFrom::Start(header.data_pos()))?;
    read_float(reader, size)
}

fn string_element<R: Read + Seek>(reader: &mut R, header: &ElementHeader) -> MkvResult<String> {
    let size = header
        .data_size
        .ok_or(MkvError::InvalidEbml("string element has an unknown size"))?;
    reader.seek(SeekFrom::Start(header.data_pos()))?;
    read_string(reader, size)
}

fn binary_element<R: Read + Seek>(reader: &mut R, header: &ElementHeader) -> MkvResult<Vec<u8>> {
    let size = header
        .data_size
        .ok_or(MkvError::InvalidEbml("binary element has an unknown size"))?;
    reader.seek(SeekFrom::Start(header.data_pos()))?;
    read_binary(reader, size)
}

fn uint_to_u32(value: u64) -> MkvResult<u32> {
    u32::try_from(value).map_err(|_| MkvError::InvalidFormat("value is too large for u32"))
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;
    use crate::demux::mkv::lacing::parse_block;

    fn encode_id(id: u32) -> Vec<u8> {
        if id <= 0xFF {
            vec![id as u8]
        } else if id <= 0xFFFF {
            vec![(id >> 8) as u8, id as u8]
        } else if id <= 0xFF_FFFF {
            vec![(id >> 16) as u8, (id >> 8) as u8, id as u8]
        } else {
            id.to_be_bytes().to_vec()
        }
    }

    fn encode_size(value: u64) -> Vec<u8> {
        for len in 1..=8u8 {
            let max = (1u64 << (u32::from(len) * 7)) - 1;
            if value < max {
                let encoded = value | (1u64 << (u32::from(len) * 7));
                return encoded.to_be_bytes()[8 - usize::from(len)..].to_vec();
            }
        }
        unreachable!("size does not fit in a VINT");
    }

    fn elem(id: u32, payload: &[u8]) -> Vec<u8> {
        let mut out = encode_id(id);
        out.extend(encode_size(payload.len() as u64));
        out.extend_from_slice(payload);
        out
    }

    fn unknown_elem(id: u32, payload: &[u8]) -> Vec<u8> {
        let mut out = encode_id(id);
        out.push(0xFF);
        out.extend_from_slice(payload);
        out
    }

    fn uint(id: u32, value: u64) -> Vec<u8> {
        let bytes = value.to_be_bytes();
        let first = bytes.iter().position(|&byte| byte != 0).unwrap_or(7);
        elem(id, &bytes[first..])
    }

    fn float(id: u32, value: f64) -> Vec<u8> {
        elem(id, &value.to_be_bytes())
    }

    fn string(id: u32, value: &str) -> Vec<u8> {
        elem(id, value.as_bytes())
    }

    fn master(id: u32, children: &[Vec<u8>]) -> Vec<u8> {
        let payload: Vec<u8> = children.iter().flatten().copied().collect();
        elem(id, &payload)
    }

    fn master_unknown(id: u32, children: &[Vec<u8>]) -> Vec<u8> {
        let payload: Vec<u8> = children.iter().flatten().copied().collect();
        unknown_elem(id, &payload)
    }

    fn ebml_header() -> Vec<u8> {
        master(
            EBML,
            &[
                uint(EBML_VERSION, 1),
                uint(EBML_READ_VERSION, 1),
                uint(DOC_TYPE_VERSION, 4),
                uint(DOC_TYPE_READ_VERSION, 2),
                string(DOC_TYPE, "matroska"),
            ],
        )
    }

    fn info(title: &str, duration_ticks: f64) -> Vec<u8> {
        master(
            INFO,
            &[
                uint(TIMESTAMP_SCALE, 1_000_000),
                float(DURATION, duration_ticks),
                string(MUXING_APP, "libOpenwave tests"),
                string(WRITING_APP, "libOpenwave tests"),
                string(TITLE, title),
            ],
        )
    }

    fn test_avcc() -> Vec<u8> {
        vec![
            0x01, 0x64, 0x00, 0x1F, 0xFF, 0xE1, 0x00, 0x04, 0x67, 0x64, 0x00, 0x1F, 0x01, 0x00,
            0x02, 0x68, 0xEB,
        ]
    }

    fn video_track() -> Vec<u8> {
        master(
            TRACK_ENTRY,
            &[
                uint(TRACK_NUMBER, 1),
                uint(TRACK_UID, 1),
                uint(TRACK_TYPE, 1),
                string(CODEC_ID, "V_MPEG4/ISO/AVC"),
                elem(CODEC_PRIVATE, &test_avcc()),
                uint(DEFAULT_DURATION, 40_000_000),
                string(LANGUAGE, "eng"),
                master(
                    VIDEO,
                    &[
                        uint(PIXEL_WIDTH, 320),
                        uint(PIXEL_HEIGHT, 240),
                        uint(DISPLAY_WIDTH, 640),
                        uint(DISPLAY_HEIGHT, 480),
                    ],
                ),
            ],
        )
    }

    fn audio_track() -> Vec<u8> {
        master(
            TRACK_ENTRY,
            &[
                uint(TRACK_NUMBER, 2),
                uint(TRACK_UID, 2),
                uint(TRACK_TYPE, 2),
                string(CODEC_ID, "A_OPUS"),
                uint(DEFAULT_DURATION, 20_000_000),
                string(LANGUAGE_BCP47, "en-US"),
                master(
                    AUDIO,
                    &[
                        float(SAMPLING_FREQUENCY, 48_000.0),
                        uint(CHANNELS, 2),
                        uint(BIT_DEPTH, 16),
                    ],
                ),
            ],
        )
    }

    fn tracks(entries: &[Vec<u8>]) -> Vec<u8> {
        master(TRACKS, entries)
    }

    fn block_payload(track: u64, rel: i16, flags: u8, data: &[u8]) -> Vec<u8> {
        let mut payload = encode_size(track);
        payload.extend_from_slice(&rel.to_be_bytes());
        payload.push(flags);
        payload.extend_from_slice(data);
        payload
    }

    fn simple_block(track: u64, rel: i16, flags: u8, data: &[u8]) -> Vec<u8> {
        elem(SIMPLE_BLOCK, &block_payload(track, rel, flags, data))
    }

    fn block_group(
        track: u64,
        rel: i16,
        data: &[u8],
        duration: Option<u64>,
        has_reference: bool,
    ) -> Vec<u8> {
        let mut children = vec![elem(BLOCK, &block_payload(track, rel, 0, data))];
        if let Some(duration) = duration {
            children.push(uint(BLOCK_DURATION, duration));
        }
        if has_reference {
            children.push(elem(REFERENCE_BLOCK, &[0x7F]));
        }
        master(BLOCK_GROUP, &children)
    }

    fn cluster(timestamp: u64, children: &[Vec<u8>]) -> Vec<u8> {
        let mut all = vec![uint(TIMESTAMP, timestamp)];
        all.extend(children.iter().cloned());
        master(CLUSTER, &all)
    }

    fn cluster_unknown(timestamp: u64, children: &[Vec<u8>]) -> Vec<u8> {
        let mut all = vec![uint(TIMESTAMP, timestamp)];
        all.extend(children.iter().cloned());
        master_unknown(CLUSTER, &all)
    }

    fn build_file(segment_children: &[Vec<u8>], unknown_size: bool) -> Vec<u8> {
        let mut file = ebml_header();
        if unknown_size {
            file.extend(master_unknown(SEGMENT, segment_children));
        } else {
            file.extend(master(SEGMENT, segment_children));
        }
        file
    }

    fn open(data: Vec<u8>) -> MkvReader<Cursor<Vec<u8>>> {
        MkvReader::new(Cursor::new(data)).unwrap()
    }

    #[test]
    fn parses_metadata_and_indexes_simple_blocks() {
        let file = build_file(
            &[
                info("sample title", 1_000.0),
                tracks(&[video_track()]),
                cluster(
                    0,
                    &[
                        simple_block(1, 0, 0x80, &[1, 2, 3, 4]),
                        simple_block(1, 40, 0x00, &[5, 6, 7, 8]),
                    ],
                ),
            ],
            false,
        );

        let mut reader = open(file);

        assert_eq!(reader.info().timestamp_scale, 1_000_000);
        assert_eq!(reader.info().duration, Some(1_000_000_000));
        assert_eq!(reader.info().title.as_deref(), Some("sample title"));
        assert_eq!(reader.info().doc_type.as_deref(), Some("matroska"));
        assert_eq!(reader.cluster_count(), 1);

        let track = reader.track(1).unwrap();
        assert_eq!(track.codec, super::super::types::MkvCodec::Avc);
        assert_eq!(track.track_type, MkvTrackType::Video);
        assert_eq!(track.width, Some(320));
        assert_eq!(track.height, Some(240));
        assert_eq!(track.display_width, Some(640));
        assert_eq!(track.display_height, Some(480));
        assert!(track.avc_config.is_some());

        assert_eq!(reader.sample_count(1), Some(2));

        let first = reader.read_sample(1, 0).unwrap();
        assert_eq!(first.data, vec![1, 2, 3, 4]);
        assert_eq!(first.pts, 0);
        assert_eq!(first.duration, 40_000_000);
        assert!(first.is_keyframe);

        let second = reader.read_sample(1, 1).unwrap();
        assert_eq!(second.data, vec![5, 6, 7, 8]);
        assert_eq!(second.pts, 40_000_000);
        assert_eq!(second.duration, 40_000_000);
        assert!(!second.is_keyframe);

        let timing = reader.sample_timing(1, 1).unwrap();
        assert_eq!(timing.pts, 40_000_000);
        assert_eq!(timing.duration, 40_000_000);
        assert!(!timing.is_keyframe);
    }

    #[test]
    fn parses_audio_tracks_and_uses_bcp47_language() {
        let file = build_file(
            &[
                info("audio", 100.0),
                tracks(&[audio_track()]),
                cluster(0, &[simple_block(2, 0, 0x00, &[9, 8, 7])]),
            ],
            false,
        );

        let reader = open(file);
        let track = reader.track(2).unwrap();

        assert_eq!(track.track_type, MkvTrackType::Audio);
        assert_eq!(track.codec, super::super::types::MkvCodec::Opus);
        assert_eq!(track.language, "en-US");
        assert_eq!(track.sample_rate, Some(48_000.0));
        assert_eq!(track.channels, Some(2));

        let timing = reader.sample_timing(2, 0).unwrap();
        assert_eq!(timing.duration, 20_000_000);
        assert!(timing.is_keyframe);
    }

    #[test]
    fn parses_block_groups_and_reference_blocks() {
        let file = build_file(
            &[
                info("block groups", 100.0),
                tracks(&[video_track()]),
                cluster(
                    10,
                    &[
                        block_group(1, 0, &[1, 1], Some(100), false),
                        block_group(1, 100, &[2, 2], Some(100), true),
                    ],
                ),
            ],
            false,
        );

        let mut reader = open(file);

        let first = reader.read_sample(1, 0).unwrap();
        assert_eq!(first.pts, 10_000_000);
        assert_eq!(first.duration, 100_000_000);
        assert!(first.is_keyframe);

        let second = reader.read_sample(1, 1).unwrap();
        assert_eq!(second.pts, 110_000_000);
        assert_eq!(second.duration, 100_000_000);
        assert!(!second.is_keyframe);
    }

    #[test]
    fn distributes_default_duration_across_laced_frames() {
        let laced = block_payload(1, 0, 0b0000_0010, &[2, 3, 2, 1, 1, 1, 2, 2, 3]);
        let file = build_file(
            &[
                info("laced", 100.0),
                tracks(&[video_track()]),
                cluster(0, &[elem(SIMPLE_BLOCK, &laced)]),
            ],
            false,
        );

        let mut reader = open(file);
        assert_eq!(reader.sample_count(1), Some(3));

        let timings: Vec<_> = (0..3)
            .map(|index| reader.sample_timing(1, index).unwrap())
            .collect();

        assert_eq!(timings[0].pts, 0);
        assert_eq!(timings[0].duration, 40_000_000);
        assert_eq!(timings[1].pts, 40_000_000);
        assert_eq!(timings[1].duration, 40_000_000);
        assert_eq!(timings[2].pts, 80_000_000);
        assert_eq!(timings[2].duration, 40_000_000);

        let frames: Vec<_> = (0..3)
            .map(|index| reader.read_sample(1, index).unwrap().data)
            .collect();
        assert_eq!(frames, vec![vec![1, 1, 1], vec![2, 2], vec![3]]);
    }

    #[test]
    fn orders_packets_by_file_position() {
        let file = build_file(
            &[
                info("interleaved", 100.0),
                tracks(&[video_track(), audio_track()]),
                cluster(
                    0,
                    &[
                        simple_block(1, 0, 0x80, &[1]),
                        simple_block(2, 0, 0x00, &[2]),
                        simple_block(1, 40, 0x00, &[3]),
                        simple_block(2, 20, 0x00, &[4]),
                    ],
                ),
            ],
            false,
        );

        let mut reader = open(file);
        let packets: Vec<_> = reader.packets().map(Result::unwrap).collect();
        let ids: Vec<_> = packets.iter().map(|packet| packet.track_id).collect();

        assert_eq!(ids, vec![1, 2, 1, 2]);
        assert_eq!(packets[0].pts, 0);
        assert_eq!(packets[1].pts, 0);
        assert_eq!(packets[2].pts, 40_000_000);
        assert_eq!(packets[3].pts, 20_000_000);
    }

    #[test]
    fn supports_unknown_size_segment_and_cluster() {
        let file = build_file(
            &[
                info("unknown", 100.0),
                tracks(&[video_track()]),
                cluster_unknown(0, &[simple_block(1, 0, 0x80, &[1, 2])]),
                cluster_unknown(40, &[simple_block(1, 0, 0x80, &[3, 4])]),
            ],
            true,
        );

        let mut reader = open(file);
        assert_eq!(reader.cluster_count(), 2);
        assert_eq!(reader.sample_count(1), Some(2));

        let first = reader.read_sample(1, 0).unwrap();
        assert_eq!(first.data, vec![1, 2]);
        assert_eq!(first.pts, 0);

        let second = reader.read_sample(1, 1).unwrap();
        assert_eq!(second.data, vec![3, 4]);
        assert_eq!(second.pts, 40_000_000);
    }

    #[test]
    fn parses_blocks_through_the_public_lacing_api() {
        let payload = block_payload(1, 0, 0, &[1, 2, 3]);
        let parsed = parse_block(&payload).unwrap();
        assert_eq!(parsed.track_number, 1);
        assert_eq!(parsed.frames.len(), 1);
    }

    #[test]
    fn rejects_blocks_for_unknown_tracks() {
        let file = build_file(
            &[
                info("bad track", 100.0),
                tracks(&[video_track()]),
                cluster(0, &[simple_block(9, 0, 0x80, &[1])]),
            ],
            false,
        );

        assert!(MkvReader::new(Cursor::new(file)).is_err());
    }

    #[test]
    fn rejects_files_without_segment() {
        assert!(MkvReader::new(Cursor::new(ebml_header())).is_err());
    }
}
