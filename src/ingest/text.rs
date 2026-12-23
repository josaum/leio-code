//! Incremental decoding. A short read or a record boundary is never EOF.
use std::io::{self, Read};

use anyhow::Result;
use encoding_rs::{DecoderResult, UTF_8, UTF_16BE, UTF_16LE};

use super::batch::Source;

pub(super) const BUFFER: usize = 64 * 1024;

pub(super) fn read(input: impl Read, source: Source<'_, '_>) -> Result<()> {
    limited(input, source, u64::MAX)
}

pub(super) fn limited(input: impl Read, mut source: Source<'_, '_>, limit: u64) -> Result<()> {
    // One sentinel byte distinguishes true EOF from excess expansion, even
    // if an archive understated the uncompressed size.
    let mut input = input.take(limit.saturating_add(1));
    let mut bytes = vec![0; BUFFER];
    let mut size = 0;
    // Short reads are common for deflated members. Wait for a possible BOM.
    while size < 2 {
        match input.read(&mut bytes[size..]) {
            Ok(0) => break,
            Ok(n) => size += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return source.finish("read_error"),
        }
    }
    let (encoding, mut consumed) = match &bytes[..size] {
        [0xff, 0xfe, ..] => (UTF_16LE, 2),
        [0xfe, 0xff, ..] => (UTF_16BE, 2),
        _ => (UTF_8, 0),
    };
    source.format = match (source.format, encoding) {
        ("gzip", e) if e == UTF_16LE => "gzip-utf16le",
        ("gzip", e) if e == UTF_16BE => "gzip-utf16be",
        (_, e) if e == UTF_16LE => "utf16le",
        (_, e) if e == UTF_16BE => "utf16be",
        (format, _) => format,
    };
    // Preserve UTF-8 byte-for-byte, including a UTF-8 BOM, newlines and whitespace.
    let mut decoder = encoding.new_decoder_without_bom_handling();
    let mut decoded = String::with_capacity(BUFFER);
    let mut first = true;
    loop {
        if input.limit() == 0 {
            return source.finish("limit");
        }
        decoded.clear();
        let (outcome, read) = decoder.decode_to_string_without_replacement(
            &bytes[consumed..size],
            &mut decoded,
            size == 0,
        );
        consumed += read;
        if decoded.contains('\0') || (encoding == UTF_8 && bytes[..size].contains(&0)) {
            return source.finish("binary");
        }
        if matches!(outcome, DecoderResult::Malformed(..)) {
            return source.finish("invalid_encoding");
        }
        if !decoded.is_empty() || size == 0 {
            if first
                && decoded
                    .trim_start_matches('\u{feff}')
                    .lines()
                    .next()
                    .is_some_and(|line| {
                        line.starts_with("-----BEGIN ") && line.contains("PRIVATE KEY")
                    })
            {
                return source.finish("protected");
            }
            first = false;
            source.decoded(&decoded)?;
        }
        if matches!(outcome, DecoderResult::OutputFull) {
            continue;
        }
        if size == 0 {
            return source.finish("ok");
        }
        consumed = 0;
        size = loop {
            match input.read(&mut bytes) {
                Ok(n) => break n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return source.finish("read_error"),
            }
        };
    }
}
