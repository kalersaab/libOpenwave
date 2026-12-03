use crate::audio::aac::{AacConfig, AacDecoder, AdtsHeader};
use crate::demux::mp4::{Mp4Reader, Mp4Track, TrackType};
use std::{
    error::Error,
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::Path,
};

#[derive(Debug, Clone, Copy)]
pub struct AacStreamInfo {
    pub channels: u16,
    pub sample_rate: u32,
}

enum Container {
    Adts {
        file: File,
        frames: Vec<(u64, usize)>,
    },
    Mp4 {
        reader: Mp4Reader<File>,
        track_id: u32,
        sample_count: usize,
    },
}

impl Container {
    fn frame_count(&self) -> usize {
        match self {
            Container::Adts { frames, .. } => frames.len(),
            Container::Mp4 { sample_count, .. } => *sample_count,
        }
    }
}

pub struct AacStreamReader {
    container: Container,
    decoder: AacDecoder,
    info: AacStreamInfo,
    samples_per_frame: usize,
    start_frames: u64,
    total_frames: u64,
    position_frames: u64,
    next_frame: usize,
    skip_frames: usize,
    buffer: Vec<f32>,
    buffer_pos: usize,
}

impl AacStreamReader {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, Box<dyn Error>> {
        let mut file = File::open(path)?;
        let file_len = file.metadata()?.len();

        let mut header = [0u8; 16];
        let header_len = read_up_to(&mut file, &mut header)?;

        if is_iso_bmff(&header[..header_len]) {
            file.seek(SeekFrom::Start(0))?;
            return Self::open_mp4(file);
        }

        Self::open_adts(file, file_len, &header[..header_len])
    }

    fn open_adts(mut file: File, file_len: u64, header: &[u8]) -> Result<Self, Box<dyn Error>> {
        let start = id3_len(header).unwrap_or(0).min(file_len);

        let mut frames = Vec::new();
        let mut config = None;
        let mut position = start;
        let mut frame_header = [0u8; 7];

        while position + frame_header.len() as u64 <= file_len {
            file.seek(SeekFrom::Start(position))?;
            if read_up_to(&mut file, &mut frame_header)? < frame_header.len() {
                break;
            }

            let parsed = match AdtsHeader::parse(&frame_header) {
                Ok(parsed) => parsed,
                Err(_) => {
                    position += 1;
                    continue;
                }
            };

            let header_size = if frame_header[1] & 1 == 0 { 9 } else { 7 };
            let frame_len = parsed.frame_length as u64;

            if frame_len < header_size || position.saturating_add(frame_len) > file_len {
                position += 1;
                continue;
            }

            if config.is_none() {
                config = Some(AacConfig::from(&parsed));
            }

            frames.push((position, frame_len as usize));
            position += frame_len;
        }

        let config = config.ok_or_else(|| io::Error::other("No ADTS AAC frames found"))?;
        let info = AacStreamInfo {
            channels: u16::from(config.channels),
            sample_rate: config.sample_rate_hz(),
        };
        let total_frames = frames.len() as u64 * config.frame_length as u64;

        Ok(Self::new(
            Container::Adts { file, frames },
            config,
            info,
            0,
            total_frames,
        ))
    }

    fn open_mp4(file: File) -> Result<Self, Box<dyn Error>> {
        let reader = Mp4Reader::new(file)?;

        let track = reader
            .tracks()
            .iter()
            .find(|track| {
                track.track_type == TrackType::Audio && !track.codec_private_data.is_empty()
            })
            .ok_or_else(|| io::Error::other("MP4 file contains no AAC audio track"))?;

        let config = AacConfig::from_audio_specific_config(&track.codec_private_data)?;
        let track_id = track.track_id;
        let sample_count = reader
            .sample_count(track_id)
            .ok_or_else(|| io::Error::other("MP4 AAC track contains no samples"))?;

        if sample_count == 0 {
            return Err(io::Error::other("MP4 AAC track contains no samples").into());
        }

        let info = AacStreamInfo {
            channels: u16::from(config.channels),
            sample_rate: config.sample_rate_hz(),
        };
        let (start_frames, total_frames) = playback_window(
            track,
            reader.timescale(),
            info.sample_rate,
            config.frame_length as usize,
            sample_count,
        );

        Ok(Self::new(
            Container::Mp4 {
                reader,
                track_id,
                sample_count,
            },
            config,
            info,
            start_frames,
            total_frames,
        ))
    }

    fn new(
        container: Container,
        config: AacConfig,
        info: AacStreamInfo,
        start_frames: u64,
        total_frames: u64,
    ) -> Self {
        let samples_per_frame = config.frame_length as usize;
        Self {
            container,
            decoder: AacDecoder::new(config),
            info,
            samples_per_frame,
            start_frames,
            total_frames,
            position_frames: 0,
            next_frame: 0,
            skip_frames: usize::try_from(start_frames).unwrap_or(usize::MAX),
            buffer: Vec::new(),
            buffer_pos: 0,
        }
    }

    pub fn info(&self) -> AacStreamInfo {
        self.info
    }

    pub fn total_frames(&self) -> u64 {
        self.total_frames
    }

    pub fn seek_frame(&mut self, frame: u64) -> Result<(), Box<dyn Error>> {
        if frame > self.total_frames {
            return Err(io::Error::other("Seek frame is beyond the end of the AAC").into());
        }

        let source_frame = self.start_frames.saturating_add(frame);
        self.position_frames = frame;
        self.set_source_position(source_frame);
        Ok(())
    }

    fn set_source_position(&mut self, source_frame: u64) {
        let samples_per_frame = self.samples_per_frame as u64;
        let frame_index = (source_frame / samples_per_frame) as usize;
        let offset = usize::try_from(source_frame % samples_per_frame).unwrap_or(0);

        if frame_index == 0 {
            self.next_frame = 0;
            self.skip_frames = offset;
        } else {
            self.next_frame = frame_index - 1;
            self.skip_frames = self.samples_per_frame + offset;
        }

        self.buffer.clear();
        self.buffer_pos = 0;
    }

    pub fn read_frames(&mut self, max_frames: usize) -> Result<Vec<f32>, Box<dyn Error>> {
        let channels = self.info.channels as usize;
        if max_frames == 0 || channels == 0 {
            return Ok(Vec::new());
        }

        let total = self.total_frames();
        if self.position_frames >= total {
            return Ok(Vec::new());
        }

        let wanted = max_frames.min((total - self.position_frames) as usize);
        let mut output = Vec::with_capacity(wanted * channels);
        let mut produced_frames = 0;

        while produced_frames < wanted {
            if self.buffer_pos < self.buffer.len() {
                let available = (self.buffer.len() - self.buffer_pos) / channels;
                let take = available.min(wanted - produced_frames);
                let end = self.buffer_pos + take * channels;
                output.extend_from_slice(&self.buffer[self.buffer_pos..end]);
                self.buffer_pos = end;
                produced_frames += take;

                if self.buffer_pos >= self.buffer.len() {
                    self.buffer.clear();
                    self.buffer_pos = 0;
                }
                continue;
            }

            if self.next_frame >= self.container.frame_count() {
                break;
            }

            let decoded = match self.decode_frame(self.next_frame) {
                Ok(decoded) => decoded,
                Err(error) => {
                    eprintln!(
                        "OpenWave: AAC frame {} decode failed: {error}",
                        self.next_frame
                    );
                    vec![0.0; self.samples_per_frame * channels]
                }
            };
            self.next_frame += 1;

            let decoded_frames = decoded.len() / channels;
            let skip = self.skip_frames.min(decoded_frames);
            self.skip_frames -= skip;
            let skip_samples = skip * channels;

            let decoded = if skip_samples < decoded.len() {
                &decoded[skip_samples..]
            } else {
                &[]
            };

            self.buffer.clear();
            self.buffer.extend_from_slice(decoded);
            self.buffer_pos = 0;
        }

        self.position_frames += produced_frames as u64;
        Ok(output)
    }

    fn decode_frame(&mut self, index: usize) -> Result<Vec<f32>, Box<dyn Error>> {
        match &mut self.container {
            Container::Adts { file, frames } => {
                let (offset, len) = frames[index];
                file.seek(SeekFrom::Start(offset))?;
                let mut data = vec![0u8; len];
                file.read_exact(&mut data)?;
                Ok(self.decoder.decode_frame(&data)?)
            }
            Container::Mp4 {
                reader, track_id, ..
            } => {
                let sample = reader.read_sample(*track_id, index as u32)?;
                Ok(self.decoder.decode_frame(&sample.data)?)
            }
        }
    }
}

fn playback_window(
    track: &Mp4Track,
    movie_timescale: u32,
    sample_rate: u32,
    samples_per_frame: usize,
    sample_count: usize,
) -> (u64, u64) {
    let available = sample_count as u64 * samples_per_frame as u64;

    let Some(edit) = track.edit_list.iter().find(|entry| entry.media_time >= 0) else {
        return (0, available);
    };

    let media_timescale = u64::from(track.timescale.max(1));
    let movie_timescale = if movie_timescale > 0 {
        u64::from(movie_timescale)
    } else {
        media_timescale
    };

    let start = if edit.media_time > 0 {
        scale_round(edit.media_time as u64, sample_rate as u64, media_timescale)
    } else {
        0
    };

    let duration = if edit.segment_duration > 0 {
        scale_round(edit.segment_duration, sample_rate as u64, movie_timescale)
    } else {
        available.saturating_sub(start)
    };

    let remaining = available.saturating_sub(start);
    let total = duration.min(remaining);

    if total == 0 {
        (0, available)
    } else {
        (start.min(available), total)
    }
}

fn scale_round(value: u64, numerator: u64, denominator: u64) -> u64 {
    let denominator = u128::from(denominator.max(1));
    ((u128::from(value) * u128::from(numerator) + denominator / 2) / denominator) as u64
}

fn is_iso_bmff(header: &[u8]) -> bool {
    header.len() >= 8
        && matches!(
            &header[4..8],
            b"ftyp" | b"moov" | b"mdat" | b"free" | b"skip" | b"wide"
        )
}

fn id3_len(header: &[u8]) -> Option<u64> {
    if header.len() < 10 || &header[..3] != b"ID3" {
        return None;
    }

    let size = ((header[6] as u64 & 0x7F) << 21)
        | ((header[7] as u64 & 0x7F) << 14)
        | ((header[8] as u64 & 0x7F) << 7)
        | (header[9] as u64 & 0x7F);

    Some(10 + size)
}

fn read_up_to(file: &mut File, buffer: &mut [u8]) -> io::Result<usize> {
    let mut total = 0usize;
    while total < buffer.len() {
        match file.read(&mut buffer[total..])? {
            0 => break,
            read => total += read,
        }
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn adts_frame(payload_len: usize) -> Vec<u8> {
        let frame_len = 7 + payload_len;
        let mut frame = vec![0u8; 7 + payload_len];
        frame[0] = 0xFF;
        frame[1] = 0xF1;
        frame[2] = 0x50; // AAC-LC, 44100 Hz.
        frame[3] = 0x80 | ((frame_len >> 11) as u8 & 0x03);
        frame[4] = ((frame_len >> 3) & 0xFF) as u8;
        frame[5] = ((frame_len & 0x07) as u8) << 5 | 0x1F;
        frame[6] = 0xFC;
        frame
    }

    fn temp_path(name: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("openwave-aac-{name}-{nonce}"))
    }

    #[test]
    fn reads_adts_frames_and_seeks() {
        let path = temp_path("adts");
        let mut data = Vec::new();
        for _ in 0..3 {
            data.extend_from_slice(&adts_frame(100));
        }
        fs::write(&path, &data).unwrap();

        let mut reader = AacStreamReader::open(&path).unwrap();
        assert_eq!(reader.info().sample_rate, 44_100);
        assert_eq!(reader.info().channels, 2);
        assert_eq!(reader.total_frames(), 3 * 1024);

        let first = reader.read_frames(1024).unwrap();
        assert_eq!(first.len(), 1024 * 2);

        reader.seek_frame(1024).unwrap();
        let second = reader.read_frames(1024).unwrap();
        assert_eq!(second.len(), 1024 * 2);

        assert!(reader.seek_frame(reader.total_frames() + 1).is_err());

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn skips_id3_tag_before_adts_frames() {
        let path = temp_path("id3");
        let mut data = Vec::new();
        data.extend_from_slice(b"ID3");
        data.extend_from_slice(&[4, 0, 0, 0, 0, 0, 0x10]);
        data.extend_from_slice(&[0u8; 16]);
        data.extend_from_slice(&adts_frame(64));
        fs::write(&path, &data).unwrap();

        let reader = AacStreamReader::open(&path).unwrap();
        assert_eq!(reader.total_frames(), 1024);

        let _ = fs::remove_file(&path);
    }

    fn track(edit_list: Vec<crate::demux::mp4::EditListEntry>) -> Mp4Track {
        Mp4Track {
            track_id: 1,
            track_type: TrackType::Audio,
            timescale: 44_100,
            duration: 0,
            codec_private_data: Vec::new(),
            width: None,
            height: None,
            sample_rate: Some(44_100),
            channels: Some(2),
            edit_list,
        }
    }

    #[test]
    fn playback_window_uses_edit_list_start_and_duration() {
        let track = track(vec![crate::demux::mp4::EditListEntry {
            segment_duration: 44_100,
            media_time: 1024,
            media_rate: 65_536,
        }]);

        let (start, total) = playback_window(&track, 44_100, 44_100, 1024, 45);
        assert_eq!(start, 1024);
        assert_eq!(total, 44_100);
    }

    #[test]
    fn playback_window_without_edit_list_uses_all_samples() {
        let track = track(Vec::new());
        let (start, total) = playback_window(&track, 44_100, 44_100, 1024, 45);
        assert_eq!(start, 0);
        assert_eq!(total, 45 * 1024);
    }
}
