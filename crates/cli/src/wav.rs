// SPDX-License-Identifier: GPL-3.0-or-later
//! Streaming WAV writer for `run --audio-out` (D75): canonical 44-byte
//! RIFF/WAVE header, 16-bit PCM, sizes patched when the file is finished.

use std::fs::File;
use std::io::{self, BufWriter, Seek, SeekFrom, Write};
use std::path::Path;

const HEADER_LEN: u32 = 44;
/// Largest data chunk that still fits the 32-bit RIFF size field.
const MAX_DATA: u64 = (u32::MAX - 36) as u64;

pub struct WavWriter {
    out: BufWriter<File>,
    data_bytes: u64,
    truncated: bool,
}

impl WavWriter {
    pub fn create(path: &Path, sample_rate: u32, channels: u16) -> io::Result<Self> {
        let mut out = BufWriter::new(File::create(path)?);
        let block_align = channels * 2;
        let mut h = Vec::with_capacity(HEADER_LEN as usize);
        h.extend_from_slice(b"RIFF");
        h.extend_from_slice(&36u32.to_le_bytes());
        h.extend_from_slice(b"WAVE");
        h.extend_from_slice(b"fmt ");
        h.extend_from_slice(&16u32.to_le_bytes());
        h.extend_from_slice(&1u16.to_le_bytes());
        h.extend_from_slice(&channels.to_le_bytes());
        h.extend_from_slice(&sample_rate.to_le_bytes());
        h.extend_from_slice(&(sample_rate * u32::from(block_align)).to_le_bytes());
        h.extend_from_slice(&block_align.to_le_bytes());
        h.extend_from_slice(&16u16.to_le_bytes());
        h.extend_from_slice(b"data");
        h.extend_from_slice(&0u32.to_le_bytes());
        out.write_all(&h)?;
        Ok(Self {
            out,
            data_bytes: 0,
            truncated: false,
        })
    }

    /// Appends samples (little-endian). Once the 4 GiB limit would be
    /// exceeded, the rest is dropped and a message is printed once.
    pub fn write_samples(&mut self, s: &[i16]) -> io::Result<()> {
        let room = ((MAX_DATA - self.data_bytes) / 2) as usize;
        let s = if s.len() > room {
            if !self.truncated {
                eprintln!("[pc-port] audio: WAV size limit (4 GiB) reached, dropping the rest");
            }
            self.truncated = true;
            &s[..room]
        } else {
            s
        };
        for v in s {
            self.out.write_all(&v.to_le_bytes())?;
        }
        self.data_bytes += s.len() as u64 * 2;
        Ok(())
    }

    /// Bytes of sample data written so far.
    pub fn data_bytes(&self) -> u64 {
        self.data_bytes
    }

    /// Patches the RIFF and data sizes and flushes.
    pub fn finish(mut self) -> io::Result<()> {
        let data = self.data_bytes as u32;
        self.out.seek(SeekFrom::Start(4))?;
        self.out.write_all(&(36 + data).to_le_bytes())?;
        self.out.seek(SeekFrom::Start(40))?;
        self.out.write_all(&data.to_le_bytes())?;
        self.out.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(data: u32) -> Vec<u8> {
        let mut h = Vec::new();
        h.extend_from_slice(b"RIFF");
        h.extend_from_slice(&(36 + data).to_le_bytes());
        h.extend_from_slice(b"WAVEfmt ");
        h.extend_from_slice(&16u32.to_le_bytes());
        h.extend_from_slice(&1u16.to_le_bytes());
        h.extend_from_slice(&2u16.to_le_bytes());
        h.extend_from_slice(&48000u32.to_le_bytes());
        h.extend_from_slice(&192000u32.to_le_bytes());
        h.extend_from_slice(&4u16.to_le_bytes());
        h.extend_from_slice(&16u16.to_le_bytes());
        h.extend_from_slice(b"data");
        h.extend_from_slice(&data.to_le_bytes());
        h
    }

    #[test]
    fn three_stereo_frames() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.wav");
        let mut w = WavWriter::create(&p, 48000, 2).unwrap();
        w.write_samples(&[1, -1, 256]).unwrap();
        w.write_samples(&[i16::MIN, i16::MAX, -2]).unwrap();
        assert_eq!(w.data_bytes(), 12);
        w.finish().unwrap();
        let mut want = header(12);
        want.extend_from_slice(&[1, 0, 0xff, 0xff, 0, 1, 0, 0x80, 0xff, 0x7f, 0xfe, 0xff]);
        assert_eq!(std::fs::read(&p).unwrap(), want);
    }

    #[test]
    fn empty_file_is_a_valid_header() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("e.wav");
        WavWriter::create(&p, 48000, 2).unwrap().finish().unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), header(0));
    }
}
