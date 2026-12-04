//! Integration tests for PLAN-093 (Phase 0A: CP936 adaptive decoding & fallback quoting).

use ash_core::cmd::encoding::{decode_with_codepage, DecodedLines};
use ash_core::cmd::external::{
    build_posix_command, build_powershell_command, execute_external,
};
use std::io::Cursor;

#[test]
fn cp936_and_utf8_decoding_and_multiline_stream() {
    // Valid UTF-8 fast path should not be mangled even when codepage is 936.
    let utf8_bytes = "UTF-8 中文测试 🚀".as_bytes();
    assert_eq!(decode_with_codepage(utf8_bytes, Some(936)), "UTF-8 中文测试 🚀");

    // GBK/CP936: "你好，自动壳！"
    // 你=C4 E3, 好=BA C3, ，=A3 AC, 自=D7 D4, 动=B6 AF, 壳=BF C7, ！=A3 A1
    let gbk_bytes = [
        0xC4, 0xE3, 0xBA, 0xC3, 0xA3, 0xAC, 0xD7, 0xD4, 0xB6, 0xAF, 0xBF, 0xC7, 0xA3, 0xA1,
    ];
    assert_eq!(decode_with_codepage(&gbk_bytes, Some(936)), "你好，自动壳！");

    // Shift-JIS (CP932): "テスト" -> 0x83 0x65 0x83 0x58 0x83 0x67
    let sjis_bytes = [0x83, 0x65, 0x83, 0x58, 0x83, 0x67];
    assert_eq!(decode_with_codepage(&sjis_bytes, Some(932)), "テスト");

    // Invalid UTF-8 with UTF-8 codepage falls back lossily without panic.
    let bad = [0xFF, 0xFE, b'A'];
    assert!(decode_with_codepage(&bad, Some(65001)).ends_with('A'));

    // DecodedLines must decode CP936 CRLF + LF lines without InvalidData error.
    let mut stream = Vec::new();
    stream.extend_from_slice(&[0xC4, 0xE3, 0xBA, 0xC3]); // 你好
    stream.extend_from_slice(b"\r\n");
    stream.extend_from_slice(&[0xCA, 0xC0, 0xBD, 0xE7]); // 世界
    stream.push(b'\n');
    let lines: Vec<String> = DecodedLines::with_codepage(Cursor::new(stream), Some(936))
        .map(|r| r.expect("DecodedLines should not fail on CP936"))
        .collect();
    assert_eq!(lines, vec!["你好", "世界"]);
}

#[test]
fn fallback_command_builders_quote_metacharacters() {
    let ps = build_powershell_command(
        "Write-Output",
        &[
            "hello; echo INJECTED".to_string(),
            "$(whoami)".to_string(),
            "$env:TEMP".to_string(),
            "a'b\"c`d & |".to_string(),
        ],
    );
    assert_eq!(
        ps,
        "Write-Output 'hello; echo INJECTED' '$(whoami)' '$env:TEMP' 'a''b\"c`d & |'"
    );

    let ps_head = build_powershell_command("my;evil cmd", &["x".to_string()]);
    assert_eq!(ps_head, "& 'my;evil cmd' 'x'");
    assert_eq!(build_powershell_command(".", &[]), "& '.'");
    assert_eq!(
        build_powershell_command("Write-Output", &["safe\u{2019}; Write-Output PWNED #".to_string()]),
        "Write-Output 'safe\u{2019}\u{2019}; Write-Output PWNED #'"
    );

    let sh = build_posix_command(
        "printf",
        &[
            "hello; echo INJECTED".to_string(),
            "$(id)".to_string(),
            "it's".to_string(),
        ],
    );
    assert_eq!(
        sh,
        "printf 'hello; echo INJECTED' '$(id)' 'it'\\''s'"
    );

    let sh_head = build_posix_command("my;evil cmd", &["x".to_string()]);
    assert_eq!(sh_head, "'my;evil cmd' 'x'");
}

#[cfg(windows)]
#[test]
fn powershell_fallback_does_not_execute_injected_payload() {
    let dir = std::env::temp_dir();
    // Write-Output is not a standalone executable, so it enters the PowerShell fallback.
    let out = execute_external(
        "Write-Output \"safe_prefix; Write-Output INJECTED_PAYLOAD\" \"$env:PATH\" \"safe\u{2019}; Write-Output PWNED #\"",
        &dir,
        true,
    )
    .expect("PowerShell fallback should succeed")
    .expect("Write-Output should emit text");

    assert!(
        out.contains("safe_prefix; Write-Output INJECTED_PAYLOAD"),
        "literal semicolon payload must be preserved, got: {out:?}"
    );
    assert!(
        out.contains("$env:PATH"),
        "env var must not be expanded inside single-quoted fallback arg, got: {out:?}"
    );
    assert!(
        out.contains("safe\u{2019}; Write-Output PWNED #"),
        "Unicode curly single quote must not break out of literal, got: {out:?}"
    );
    assert_eq!(
        out.lines().count(),
        3,
        "expected exactly 3 literal output lines (no injected command), got: {out:?}"
    );
}
