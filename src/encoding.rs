use std::borrow::Cow;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use deno_task_shell::{
    ExecuteResult, ShellCommand, ShellCommandContext, ShellPipeReader, ShellPipeWriter,
};
use encoding_rs::{DecoderResult, EncoderResult, Encoding};
use futures::future::LocalBoxFuture;
use futures::FutureExt;

use crate::shell::{arg_strings, ExecCtx, PathAccess};
use crate::workspace_cache;

static ICONV_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Resolves an encoding label (WHATWG labels plus common Windows code-page aliases).
///
/// Returns `Ok(None)` for `"auto"` or `"none"` (meaning default UTF-8 / no forced transcoding).
pub(crate) fn resolve_encoding(label: &str) -> Result<Option<&'static Encoding>, String> {
    let norm = label.trim().to_ascii_lowercase();
    if norm.is_empty() || norm == "auto" || norm == "none" {
        return Ok(None);
    }
    let mapped = match norm.as_str() {
        "cp932" | "ms932" | "windows-31j" | "sjis" | "shift_jis" | "shift-jis" => {
            Some(encoding_rs::SHIFT_JIS)
        }
        "cp936" | "ms936" | "gbk" | "gb2312" => Some(encoding_rs::GBK),
        "gb18030" => Some(encoding_rs::GB18030),
        "cp949" | "ms949" | "euc-kr" | "euckr" => Some(encoding_rs::EUC_KR),
        "cp950" | "ms950" | "big5" => Some(encoding_rs::BIG5),
        "euc-jp" | "eucjp" => Some(encoding_rs::EUC_JP),
        "cp1252" | "latin1" | "iso-8859-1" => Some(encoding_rs::WINDOWS_1252),
        "utf8" | "utf-8" => Some(encoding_rs::UTF_8),
        "utf16le" | "utf-16le" => Some(encoding_rs::UTF_16LE),
        "utf16be" | "utf-16be" => Some(encoding_rs::UTF_16BE),
        other => Encoding::for_label(other.as_bytes()),
    };
    mapped
        .map(Some)
        .ok_or_else(|| format!("unsupported encoding '{label}'"))
}

/// Reads optional opt-in fallback encoding from `FASTSH_FALLBACK_ENCODING`.
///
/// When set (e.g. `cp932`, `gbk`, `windows-1252`), non-UTF-8 text files searched by `rg`/`grep`
/// automatically fall back to this encoding without affecting valid UTF-8 or binary files.
pub(crate) fn fallback_encoding_from_env() -> Option<&'static Encoding> {
    let raw = std::env::var("FASTSH_FALLBACK_ENCODING").ok()?;
    resolve_encoding(&raw).ok().flatten()
}

/// Decodes raw bytes into UTF-8 bytes for text searching (`rg` / `grep`).
///
/// - When `explicit` is `Some(enc)` (other than UTF-8), always decodes with `enc`.
/// - When `explicit` is `None` and `fallback` is `Some(fb)`, returns `Cow::Borrowed(bytes)`
///   with zero allocation for valid UTF-8, skips binary files (NUL in first 64 KiB unless
///   UTF-16 BOM matches or `text_mode` is true), and falls back to raw bytes if `fb`
///   decoding encounters invalid sequences (preventing compressed/binary garbage matches).
/// - When both are `None`, returns `Cow::Borrowed(bytes)` with zero overhead.
pub(crate) fn decode_for_search<'a>(
    bytes: &'a [u8],
    explicit: Option<&'static Encoding>,
    fallback: Option<&'static Encoding>,
    text_mode: bool,
) -> Cow<'a, [u8]> {
    if let Some(enc) = explicit {
        if enc == encoding_rs::UTF_8 {
            return Cow::Borrowed(bytes);
        }
        let (decoded, _) = decode_with_encoding(bytes, enc);
        return Cow::Owned(decoded.into_owned().into_bytes());
    }
    if let Some(fb) = fallback {
        if fb == encoding_rs::UTF_8 || std::str::from_utf8(bytes).is_ok() {
            return Cow::Borrowed(bytes);
        }
        let has_utf16_bom = (fb == encoding_rs::UTF_16LE && bytes.starts_with(&[0xFF, 0xFE]))
            || (fb == encoding_rs::UTF_16BE && bytes.starts_with(&[0xFE, 0xFF]));
        if !text_mode
            && !has_utf16_bom
            && memchr::memchr(0, &bytes[..bytes.len().min(65_536)]).is_some()
        {
            return Cow::Borrowed(bytes);
        }
        let (decoded, had_errors) = decode_with_encoding(bytes, fb);
        if had_errors {
            return Cow::Borrowed(bytes);
        }
        return Cow::Owned(decoded.into_owned().into_bytes());
    }
    Cow::Borrowed(bytes)
}

fn decode_with_encoding<'a>(bytes: &'a [u8], enc: &'static Encoding) -> (Cow<'a, str>, bool) {
    if enc == encoding_rs::UTF_16LE && bytes.starts_with(&[0xFF, 0xFE]) {
        return enc.decode_with_bom_removal(bytes);
    }
    if enc == encoding_rs::UTF_16BE && bytes.starts_with(&[0xFE, 0xFF]) {
        return enc.decode_with_bom_removal(bytes);
    }
    if enc == encoding_rs::UTF_8 && bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return enc.decode_with_bom_removal(bytes);
    }
    enc.decode_without_bom_handling(bytes)
}

fn decode_strict_or_discard(
    bytes: &[u8],
    from: &'static Encoding,
    discard_invalid: bool,
) -> Result<String, String> {
    let slice = if from == encoding_rs::UTF_16LE && bytes.starts_with(&[0xFF, 0xFE]) {
        &bytes[2..]
    } else if from == encoding_rs::UTF_16BE && bytes.starts_with(&[0xFE, 0xFF]) {
        &bytes[2..]
    } else if from == encoding_rs::UTF_8 && bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        &bytes[3..]
    } else {
        bytes
    };

    let mut decoder = from.new_decoder_without_bom_handling();
    let mut out = String::with_capacity(slice.len());
    let mut src = slice;
    let mut buf = String::with_capacity(4096);

    loop {
        buf.clear();
        let (res, read) = decoder.decode_to_string_without_replacement(src, &mut buf, true);
        out.push_str(&buf);
        src = &src[read..];
        match res {
            DecoderResult::InputEmpty => break,
            DecoderResult::OutputFull => continue,
            DecoderResult::Malformed(_, _) => {
                if !discard_invalid {
                    return Err(format!(
                        "iconv: invalid byte sequence for {} (use -c to skip)",
                        from.name()
                    ));
                }
            }
        }
    }
    Ok(out)
}

/// Converts raw bytes from `from` encoding to `to` encoding.
pub(crate) fn convert_bytes(
    bytes: &[u8],
    from: &'static Encoding,
    to: &'static Encoding,
    discard_unmappable: bool,
) -> Result<Vec<u8>, String> {
    if from == to && !discard_unmappable {
        // Still validate input bytes when strict so invalid input is rejected.
        let _ = decode_strict_or_discard(bytes, from, false)?;
        return Ok(bytes.to_vec());
    }
    let decoded = decode_strict_or_discard(bytes, from, discard_unmappable)?;
    encode_utf8_to(&decoded, to, discard_unmappable)
}

fn encode_utf8_to(
    text: &str,
    to: &'static Encoding,
    discard_unmappable: bool,
) -> Result<Vec<u8>, String> {
    if to == encoding_rs::UTF_8 {
        return Ok(text.as_bytes().to_vec());
    }
    if to == encoding_rs::UTF_16LE {
        let mut out = Vec::with_capacity(text.len() * 2);
        for unit in text.encode_utf16() {
            out.extend_from_slice(&unit.to_le_bytes());
        }
        return Ok(out);
    }
    if to == encoding_rs::UTF_16BE {
        let mut out = Vec::with_capacity(text.len() * 2);
        for unit in text.encode_utf16() {
            out.extend_from_slice(&unit.to_be_bytes());
        }
        return Ok(out);
    }

    let mut encoder = to.new_encoder();
    let mut out = Vec::with_capacity(text.len() + 16);
    let mut src = text;
    let mut chunk = [0u8; 4096];

    loop {
        let (res, read, written) = encoder.encode_from_utf8_without_replacement(src, &mut chunk, true);
        out.extend_from_slice(&chunk[..written]);
        src = &src[read..];
        match res {
            EncoderResult::InputEmpty => break,
            EncoderResult::OutputFull => continue,
            EncoderResult::Unmappable(ch) => {
                if !discard_unmappable {
                    return Err(format!(
                        "iconv: cannot convert character '{ch}' (U+{:04X}) to {} (use -c to skip)",
                        ch as u32,
                        to.name()
                    ));
                }
            }
        }
    }
    Ok(out)
}

fn atomic_write_bytes(path: &Path, data: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    let seq = ICONV_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(
        "{}.iconv.tmp.{}.{seq}",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("out"),
        std::process::id()
    );
    let tmp_path = path.with_file_name(tmp_name);
    let write_res = fs::File::create(&tmp_path).and_then(|mut f| {
        f.write_all(data)?;
        f.flush()
    });
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(e);
    }
    if fs::rename(&tmp_path, path).is_err() {
        let _ = fs::remove_file(path);
        if let Err(e) = fs::rename(&tmp_path, path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(e);
        }
    }
    Ok(())
}

#[derive(Clone)]
pub struct IconvCommand {
    pub(crate) ctx: ExecCtx,
}

impl ShellCommand for IconvCommand {
    fn execute(&self, context: ShellCommandContext) -> LocalBoxFuture<'static, ExecuteResult> {
        self.ctx.stats.used_builtin.store(true, Ordering::Relaxed);
        let ctx = self.ctx.clone();
        async move {
            let args = arg_strings(&context.args);
            let cwd = context.state.cwd().clone();
            let stdin = context.stdin;
            let mut stdout = context.stdout;
            let mut stderr = context.stderr;
            let code = tokio::task::spawn_blocking(move || {
                run_iconv_sync(&args, &cwd, &ctx, stdin, &mut stdout, &mut stderr)
            })
            .await
            .unwrap_or(1);
            ExecuteResult::from_exit_code(code)
        }
        .boxed_local()
    }
}

pub(crate) fn run_iconv_sync(
    args: &[String],
    cwd: &Path,
    ctx: &ExecCtx,
    stdin: ShellPipeReader,
    stdout: &mut ShellPipeWriter,
    stderr: &mut ShellPipeWriter,
) -> i32 {
    let mut from_label = String::from("utf-8");
    let mut to_label = String::from("utf-8");
    let mut discard_unmappable = false;
    let mut list_mode = false;
    let mut output_path: Option<String> = None;
    let mut files: Vec<String> = Vec::new();
    let mut after_dashdash = false;

    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if !after_dashdash && a == "--" {
            after_dashdash = true;
            i += 1;
            continue;
        }
        if !after_dashdash && a.starts_with('-') && a.len() > 1 {
            match a.as_str() {
                "-f" | "--from-code" => {
                    i += 1;
                    let Some(v) = args.get(i) else {
                        let _ = stderr.write_line("iconv: -f requires an encoding name");
                        return 2;
                    };
                    from_label = v.clone();
                }
                "-t" | "--to-code" => {
                    i += 1;
                    let Some(v) = args.get(i) else {
                        let _ = stderr.write_line("iconv: -t requires an encoding name");
                        return 2;
                    };
                    to_label = v.clone();
                }
                "-o" | "--output" => {
                    i += 1;
                    let Some(v) = args.get(i) else {
                        let _ = stderr.write_line("iconv: -o requires a file path");
                        return 2;
                    };
                    output_path = Some(v.clone());
                }
                "-c" => discard_unmappable = true,
                "-l" | "--list" => list_mode = true,
                s if s.starts_with("--from-code=") => from_label = s[12..].to_string(),
                s if s.starts_with("--to-code=") => to_label = s[10..].to_string(),
                s if s.starts_with("--output=") => output_path = Some(s[9..].to_string()),
                s if s.starts_with("-f") && s.len() > 2 => from_label = s[2..].to_string(),
                s if s.starts_with("-t") && s.len() > 2 => to_label = s[2..].to_string(),
                s if s.starts_with("-o") && s.len() > 2 => output_path = Some(s[2..].to_string()),
                other => {
                    let _ = stderr.write_line(&format!("iconv: unsupported flag '{other}'"));
                    return 2;
                }
            }
            i += 1;
            continue;
        }
        files.push(a.clone());
        i += 1;
    }

    if list_mode {
        let supported = "utf-8\nutf-16le\nutf-16be\nshift_jis (cp932, ms932, sjis)\neuc-jp\ngbk (cp936, gb2312)\ngb18030\nbig5 (cp950)\neuc-kr (cp949)\nwindows-1252 (cp1252, latin1 via WHATWG)\n";
        let _ = stdout.write_all(supported.as_bytes());
        return 0;
    }

    let from_enc = match resolve_encoding(&from_label) {
        Ok(Some(enc)) => enc,
        Ok(None) => {
            let _ = stderr.write_line(&format!("iconv: unsupported encoding '{from_label}'"));
            return 1;
        }
        Err(e) => {
            let _ = stderr.write_line(&format!("iconv: {e}"));
            return 1;
        }
    };
    let to_enc = match resolve_encoding(&to_label) {
        Ok(Some(enc)) => enc,
        Ok(None) => {
            let _ = stderr.write_line(&format!("iconv: unsupported encoding '{to_label}'"));
            return 1;
        }
        Err(e) => {
            let _ = stderr.write_line(&format!("iconv: {e}"));
            return 1;
        }
    };

    let mut input_bytes = Vec::new();
    if files.is_empty() {
        if let Err(e) = stdin.pipe_to(&mut input_bytes) {
            let _ = stderr.write_line(&format!("iconv: stdin read error: {e}"));
            return 1;
        }
    } else {
        for f in &files {
            if f == "-" {
                if let Err(e) = stdin.clone().pipe_to(&mut input_bytes) {
                    let _ = stderr.write_line(&format!("iconv: stdin read error: {e}"));
                    return 1;
                }
            } else {
                let resolved = match ctx.resolve_path(cwd, f, PathAccess::Read) {
                    Ok(p) => p,
                    Err(e) => {
                        let _ = stderr.write_line(&format!("iconv: {e}"));
                        return 1;
                    }
                };
                match fs::read(&resolved) {
                    Ok(mut b) => input_bytes.append(&mut b),
                    Err(e) => {
                        let _ = stderr.write_line(&format!("iconv: {f}: {e}"));
                        return 1;
                    }
                }
            }
        }
    }

    let converted = match convert_bytes(&input_bytes, from_enc, to_enc, discard_unmappable) {
        Ok(b) => b,
        Err(e) => {
            let _ = stderr.write_line(&e);
            return 1;
        }
    };

    if let Some(out_arg) = output_path {
        let out_resolved = match ctx.resolve_path(cwd, &out_arg, PathAccess::Write) {
            Ok(p) => p,
            Err(e) => {
                let _ = stderr.write_line(&format!("iconv: {e}"));
                return 1;
            }
        };
        match atomic_write_bytes(&out_resolved, &converted) {
            Ok(()) => {
                workspace_cache::global().invalidate_file_mutation(&out_resolved, true);
                0
            }
            Err(e) => {
                let _ = stderr.write_line(&format!("iconv: {out_arg}: {e}"));
                1
            }
        }
    } else {
        if let Err(e) = stdout.write_all(&converted) {
            let _ = stderr.write_line(&format!("iconv: write error: {e}"));
            return 1;
        }
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_encoding_handles_common_aliases_and_rejects_unknown() {
        assert_eq!(resolve_encoding("auto").unwrap(), None);
        assert_eq!(resolve_encoding("none").unwrap(), None);
        assert_eq!(resolve_encoding("cp932").unwrap(), Some(encoding_rs::SHIFT_JIS));
        assert_eq!(resolve_encoding("Shift_JIS").unwrap(), Some(encoding_rs::SHIFT_JIS));
        assert_eq!(resolve_encoding("sjis").unwrap(), Some(encoding_rs::SHIFT_JIS));
        assert_eq!(resolve_encoding("gbk").unwrap(), Some(encoding_rs::GBK));
        assert_eq!(resolve_encoding("cp936").unwrap(), Some(encoding_rs::GBK));
        assert_eq!(resolve_encoding("utf-16le").unwrap(), Some(encoding_rs::UTF_16LE));
        assert!(resolve_encoding("not-a-real-charset").is_err());
    }

    #[test]
    fn convert_bytes_roundtrips_cp932_and_utf16le() {
        let sample = "こんにちは世界\n確定申告テスト\n";
        let sjis = convert_bytes(sample.as_bytes(), encoding_rs::UTF_8, encoding_rs::SHIFT_JIS, false).unwrap();
        assert!(std::str::from_utf8(&sjis).is_err());
        let back = convert_bytes(&sjis, encoding_rs::SHIFT_JIS, encoding_rs::UTF_8, false).unwrap();
        assert_eq!(String::from_utf8(back).unwrap(), sample);

        let u16le = convert_bytes(sample.as_bytes(), encoding_rs::UTF_8, encoding_rs::UTF_16LE, false).unwrap();
        let back_u16 = convert_bytes(&u16le, encoding_rs::UTF_16LE, encoding_rs::UTF_8, false).unwrap();
        assert_eq!(String::from_utf8(back_u16).unwrap(), sample);
    }

    #[test]
    fn convert_bytes_respects_discard_unmappable_and_invalid_input() {
        let with_emoji = "日本語🎉OK";
        assert!(convert_bytes(with_emoji.as_bytes(), encoding_rs::UTF_8, encoding_rs::SHIFT_JIS, false).is_err());
        let sjis = convert_bytes(with_emoji.as_bytes(), encoding_rs::UTF_8, encoding_rs::SHIFT_JIS, true).unwrap();
        let back = convert_bytes(&sjis, encoding_rs::SHIFT_JIS, encoding_rs::UTF_8, false).unwrap();
        assert_eq!(String::from_utf8(back).unwrap(), "日本語OK");

        // Invalid UTF-8 input is rejected strictly and skipped with -c
        let bad_utf8 = b"hello\xFFworld";
        assert!(convert_bytes(bad_utf8, encoding_rs::UTF_8, encoding_rs::UTF_8, false).is_err());
        let cleaned = convert_bytes(bad_utf8, encoding_rs::UTF_8, encoding_rs::UTF_8, true).unwrap();
        assert_eq!(String::from_utf8(cleaned).unwrap(), "helloworld");
    }

    #[test]
    fn decode_for_search_borrows_utf8_and_skips_binary_in_fallback_mode() {
        let utf8 = "通常のUTF-8テキスト".as_bytes();
        let res = decode_for_search(utf8, None, Some(encoding_rs::SHIFT_JIS), false);
        assert!(matches!(res, Cow::Borrowed(_)));

        let sjis = convert_bytes("確定申告".as_bytes(), encoding_rs::UTF_8, encoding_rs::SHIFT_JIS, false).unwrap();
        let dec = decode_for_search(&sjis, None, Some(encoding_rs::SHIFT_JIS), false);
        assert_eq!(std::str::from_utf8(&dec).unwrap(), "確定申告");

        // Binary with NUL is skipped in fallback mode
        let mut bin = vec![0x89, 0x50, 0x4E, 0x47, 0x00];
        bin.extend_from_slice(&sjis);
        let bin_res = decode_for_search(&bin, None, Some(encoding_rs::SHIFT_JIS), false);
        assert!(matches!(bin_res, Cow::Borrowed(_)));

        // Non-NUL invalid Shift_JIS bytes (0xFD, 0xFE, 0xFF) are not decoded into U+FFFD garbage
        let garbage = [0xFD, 0xFE, 0xFF, 0x80];
        let gar_res = decode_for_search(&garbage, None, Some(encoding_rs::SHIFT_JIS), false);
        assert!(matches!(gar_res, Cow::Borrowed(_)));

        // UTF-16LE with BOM works even under fallback mode
        let mut bom_u16 = vec![0xFF, 0xFE];
        bom_u16.extend_from_slice(
            &convert_bytes("テスト".as_bytes(), encoding_rs::UTF_8, encoding_rs::UTF_16LE, false).unwrap(),
        );
        let u16_res = decode_for_search(&bom_u16, None, Some(encoding_rs::UTF_16LE), false);
        assert_eq!(std::str::from_utf8(&u16_res).unwrap(), "テスト");
    }
}
