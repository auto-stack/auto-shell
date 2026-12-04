//! Console codepage detection and adaptive decoding for external command output.
//!
//! Ensures external commands emitting legacy codepages (such as CP936/GBK on
//! Chinese Windows) are decoded cleanly into UTF-8 while keeping a fast-path
//! for valid UTF-8 output (e.g. `git`, `cargo`, `rg`).

use std::io::BufRead;

/// Map a Windows console/ANSI codepage identifier to an `encoding_rs::Encoding`.
pub fn encoding_for_codepage(cp: u32) -> &'static encoding_rs::Encoding {
    match cp {
        65001 => encoding_rs::UTF_8,
        936 | 54936 => encoding_rs::GB18030,
        950 => encoding_rs::BIG5,
        932 => encoding_rs::SHIFT_JIS,
        949 => encoding_rs::EUC_KR,
        1250 => encoding_rs::WINDOWS_1250,
        1251 => encoding_rs::WINDOWS_1251,
        1252 => encoding_rs::WINDOWS_1252,
        1254 => encoding_rs::WINDOWS_1254,
        1256 => encoding_rs::WINDOWS_1256,
        874 => encoding_rs::WINDOWS_874,
        _ => encoding_rs::UTF_8,
    }
}

/// Detect the active console output codepage (or system ACP fallback) on Windows.
pub fn system_console_codepage() -> Option<u32> {
    #[cfg(windows)]
    {
        extern "system" {
            fn GetConsoleOutputCP() -> u32;
            fn GetACP() -> u32;
        }
        // SAFETY: Both Win32 functions take no arguments and return a u32 codepage ID.
        let cp = unsafe {
            let out_cp = GetConsoleOutputCP();
            if out_cp != 0 && out_cp != 65001 {
                out_cp
            } else {
                GetACP()
            }
        };
        if cp != 0 {
            Some(cp)
        } else {
            None
        }
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Decode external command bytes using a UTF-8 fast-path, falling back to `codepage`
/// when `bytes` is not valid UTF-8.
pub fn decode_with_codepage(bytes: &[u8], codepage: Option<u32>) -> String {
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_owned();
    }
    if let Some(cp) = codepage {
        let enc = encoding_for_codepage(cp);
        if enc != encoding_rs::UTF_8 {
            return enc.decode(bytes).0.into_owned();
        }
    }
    String::from_utf8_lossy(bytes).into_owned()
}

/// Decode external command bytes using the current system console codepage.
pub fn decode_external_bytes(bytes: &[u8]) -> String {
    decode_with_codepage(bytes, system_console_codepage())
}

/// Line iterator over a `BufRead` source that decodes each line with `decode_with_codepage`
/// instead of failing with `InvalidData` on non-UTF-8 codepages.
pub struct DecodedLines<R> {
    reader: R,
    codepage: Option<u32>,
}

impl<R> DecodedLines<R> {
    pub fn new(reader: R) -> Self {
        Self {
            reader,
            codepage: system_console_codepage(),
        }
    }

    pub fn with_codepage(reader: R, codepage: Option<u32>) -> Self {
        Self { reader, codepage }
    }
}

impl<R: BufRead> Iterator for DecodedLines<R> {
    type Item = std::io::Result<String>;

    fn next(&mut self) -> Option<Self::Item> {
        let mut buf = Vec::new();
        match self.reader.read_until(b'\n', &mut buf) {
            Ok(0) => None,
            Ok(_) => {
                if buf.ends_with(b"\n") {
                    buf.pop();
                    if buf.ends_with(b"\r") {
                        buf.pop();
                    }
                }
                Some(Ok(decode_with_codepage(&buf, self.codepage)))
            }
            Err(e) => Some(Err(e)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn utf8_fast_path_preserves_text() {
        let bytes = "hello 你好 🎉".as_bytes();
        assert_eq!(decode_with_codepage(bytes, Some(936)), "hello 你好 🎉");
    }

    #[test]
    fn cp936_bytes_decode_cleanly() {
        // "你好" in GBK/CP936: 0xC4 0xE3 0xBA 0xC3
        let gbk = [0xC4, 0xE3, 0xBA, 0xC3];
        assert_eq!(decode_with_codepage(&gbk, Some(936)), "你好");
    }

    #[test]
    fn decoded_lines_handles_cp936_crlf_and_lf() {
        // "中文\r\n测试\n" in GBK
        let mut data = vec![0xD6, 0xD0, 0xCE, 0xC4, b'\r', b'\n'];
        data.extend_from_slice(&[0xB2, 0xE2, 0xCA, 0xD4, b'\n']);
        let lines: Vec<String> = DecodedLines::with_codepage(Cursor::new(data), Some(936))
            .map(|r| r.unwrap())
            .collect();
        assert_eq!(lines, vec!["中文", "测试"]);
    }

    #[test]
    fn decoded_lines_handles_eof_without_trailing_newline() {
        let mut data = vec![0xC4, 0xE3, 0xBA, 0xC3, b'\n'];
        data.extend_from_slice(&[0xCA, 0xC0, 0xBD, 0xE7]); // no trailing \n
        let lines: Vec<String> = DecodedLines::with_codepage(Cursor::new(data), Some(936))
            .map(|r| r.unwrap())
            .collect();
        assert_eq!(lines, vec!["你好", "世界"]);
    }
}
