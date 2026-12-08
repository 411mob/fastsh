use std::collections::HashSet;
use std::path::{Path, PathBuf};

use deno_task_shell::parser::{
    self, CommandInner, IoFile, PipelineInner, Sequence, SequentialList, WordPart,
};

use crate::args::{FlagSpec, ParseOptions, PosixArgParser};

use super::exec::is_builtin_name;
use super::fence::{
    canonicalize_clean, check_path_within_root_access, normalize_windows_path, resolve_arg_path,
    PathAccess,
};
use super::fs_ops::{parse_slice_line_count, SliceCount};

pub(super) type FetchPipeSpec = (Vec<String>, bool, Option<usize>);
pub(super) const DYN_EXEC_INTERNAL: &str = "__fastsh_dyn_exec";

const HEAD_PIPE_FLAGS: &[FlagSpec] = &[
    FlagSpec::flag("quiet", Some('q'), Some("quiet")).with_aliases(&["silent"]),
    FlagSpec::flag("verbose", Some('v'), Some("verbose")),
    FlagSpec::str("lines", Some('n'), Some("lines")),
    FlagSpec::str("bytes", Some('c'), Some("bytes")),
];

/// Normalizes `/f/...`, `/dev/null`, and `F:\...` tokens inside a POSIX command string
/// before passing it to `deno_task_shell::parser::parse`.
pub fn preprocess_command(cmd: &str) -> String {
    let bytes = cmd.as_bytes();
    let mut out = String::with_capacity(cmd.len() + 8);
    let mut i = 0;
    let mut in_single_quote = false;
    let mut in_double_quote = false;

    while i < bytes.len() {
        let ch = cmd[i..].chars().next().unwrap();
        let ch_len = ch.len_utf8();

        if ch == '\'' && !in_double_quote {
            in_single_quote = !in_single_quote;
            out.push(ch);
            i += ch_len;
            continue;
        }

        if in_single_quote {
            out.push(ch);
            i += ch_len;
            continue;
        }

        if in_double_quote
            && ch == '\\'
            && i + 1 < bytes.len()
            && matches!(bytes[i + 1], b'\\' | b'"')
        {
            out.push('\\');
            out.push(bytes[i + 1] as char);
            i += 2;
            continue;
        }

        if ch == '"' {
            in_double_quote = !in_double_quote;
            out.push(ch);
            i += ch_len;
            continue;
        }

        // Convert MSYS/Git-Bash drive path `/f/foo` or `/dev/null` at a token boundary
        let at_boundary = i == 0
            || matches!(
                bytes[i - 1],
                b' ' | b'\t' | b'\n' | b'\r' | b'=' | b'>' | b'<' | b'(' | b'"' | b';' | b',' | b'|' | b'&'
            );

        if at_boundary && !in_double_quote && bytes[i..].starts_with(b"/dev/null") {
            let after = bytes.get(i + 9).copied();
            if after.is_none()
                || matches!(
                    after,
                    Some(b' ' | b'\t' | b'\n' | b'\r' | b';' | b'|' | b'&' | b')' | b'>' | b'<')
                )
            {
                out.push_str("NUL");
                i += 9;
                continue;
            }
        }

        if at_boundary
            && !in_double_quote
            && ch == '/'
            && i + 2 < bytes.len()
            && bytes[i + 1].is_ascii_alphabetic()
            && bytes[i + 2] == b'/'
        {
            let drive = (bytes[i + 1] as char).to_ascii_uppercase();
            out.push(drive);
            out.push(':');
            out.push('/');
            i += 3;
            continue;
        }

        // Convert `F:\foo\bar` outside single quotes to `F:/foo/bar` so POSIX parser
        // does not strip backslashes as escape sequences. Inside double quotes, continue
        // across spaces and parentheses until the closing `"` or newline.
        if at_boundary
            && ch.is_ascii_alphabetic()
            && i + 2 < bytes.len()
            && bytes[i + 1] == b':'
            && (bytes[i + 2] == b'\\' || bytes[i + 2] == b'/')
        {
            let drive = ch.to_ascii_uppercase();
            out.push(drive);
            out.push(':');
            out.push('/');
            i += 3;
            while i < bytes.len() {
                let next = cmd[i..].chars().next().unwrap();
                let stop = if in_double_quote {
                    if next == '\\' && i + 1 < bytes.len() && bytes[i + 1] == b'"' {
                        break;
                    }
                    matches!(next, '"' | '\n' | '\r')
                } else {
                    matches!(
                        next,
                        ' ' | '\t' | '\n' | '\r' | '|' | '&' | ';' | '>' | '<' | ')' | '"' | '\''
                    )
                };
                if stop {
                    break;
                }
                if next == '\\' {
                    out.push('/');
                } else {
                    out.push(next);
                }
                i += next.len_utf8();
            }
            continue;
        }

        out.push(ch);
        i += ch_len;
    }

    out
}

pub(super) fn parse_head_limit_from_pipeline(inner: &PipelineInner) -> Option<usize> {
    if let PipelineInner::Command(c) = inner {
        if let CommandInner::Simple(s) = &c.inner {
            let first = s
                .args
                .first()
                .and_then(literal_word_text)
                .map(|v| v.to_ascii_lowercase());
            if first.as_deref() == Some("head") {
                let rest: Vec<String> = s.args.iter().skip(1).filter_map(literal_word_text).collect();
                let parsed = PosixArgParser::parse(
                    "head",
                    HEAD_PIPE_FLAGS,
                    &rest,
                    ParseOptions {
                        allow_dash_number: true,
                        ..Default::default()
                    },
                )
                .ok()?;
                if parsed.last_of(&["lines", "bytes"]) == Some("bytes") {
                    return None;
                }
                if let Some(v) = parsed.last_str("lines") {
                    return match parse_slice_line_count(true, v) {
                        Ok(SliceCount::Lines(n)) => Some(n),
                        _ => None,
                    };
                }
                if let Some(num) = parsed.dash_number() {
                    return num.parse::<usize>().ok();
                }
                return Some(10);
            }
        }
    }
    None
}

#[derive(Default)]
pub(super) struct AstWalkInfo {
    pub has_builtin: bool,
    pub externals: Vec<String>,
    pub builtin_aliases: HashSet<String>,
    pub fetch_pipes: Vec<FetchPipeSpec>,
    pub has_unpiped_fetch: bool,
    pub is_single_fetch: bool,
    pub sim_cwd: Option<PathBuf>,
    pub subst_depth: usize,
    pub extra_env_upper: HashSet<String>,
}

fn check_redirect_within_root(
    redirect: &Option<parser::Redirect>,
    sim_cwd: Option<&Path>,
    root: Option<&Path>,
) -> Result<(), String> {
    let (Some(redir), Some(r)) = (redirect.as_ref(), root) else {
        return Ok(());
    };
    match &redir.io_file {
        IoFile::Fd(_) => Ok(()),
        IoFile::Word(w) => {
            let Some(raw) = literal_word_text(w) else {
                return Err(
                    "[blocked by --root: dynamic shell redirection is not allowed under --root]"
                        .to_string(),
                );
            };
            if literal_argv_word(w).is_none() {
                return Err(
                    "[blocked by --root: glob shell redirection is not allowed under --root]"
                        .to_string(),
                );
            }
            if raw.is_empty() {
                return Err(
                    "[blocked by --root: empty shell redirection is not allowed under --root]"
                        .to_string(),
                );
            }
            if raw.eq_ignore_ascii_case("NUL") || raw == "/dev/null" {
                return Ok(());
            }
            let p = normalize_windows_path(&raw);
            let is_abs = p.is_absolute()
                || matches!(p.components().next(), Some(std::path::Component::Prefix(_)));
            let cand = if is_abs {
                p
            } else if let Some(cur) = sim_cwd {
                cur.join(p)
            } else {
                return Err(
                    "[blocked by --root: relative redirection after dynamic/conditional cd is not allowed under --root]"
                        .to_string(),
                );
            };
            check_path_within_root_access(r, &cand, PathAccess::Write)?;

            let p_raw = Path::new(&raw);
            let cand_raw = if p_raw.is_absolute() {
                p_raw.to_path_buf()
            } else if let Some(cur) = sim_cwd {
                cur.join(p_raw)
            } else {
                return Err(
                    "[blocked by --root: relative redirection after dynamic/conditional cd is not allowed under --root]"
                        .to_string(),
                );
            };
            if cand_raw != cand {
                check_path_within_root_access(r, &cand_raw, PathAccess::Write)?;
            }
            Ok(())
        }
    }
}

fn expand_word_parts_for_root_glob(parts: &[WordPart]) -> Result<Vec<Vec<WordPart>>, String> {
    const MAX_BRACE_EXPAND: usize = 256;
    let mut results: Vec<Vec<WordPart>> = vec![Vec::new()];
    for part in parts {
        match part {
            WordPart::Brace(alternatives) => {
                let mut expanded: Vec<Vec<WordPart>> = Vec::new();
                for word in alternatives {
                    expanded.extend(expand_word_parts_for_root_glob(word.parts())?);
                    if expanded.len() > MAX_BRACE_EXPAND {
                        return Err(
                            "[blocked by --root: complex brace glob expansion is not allowed under --root]"
                                .to_string(),
                        );
                    }
                }
                if expanded.is_empty() {
                    continue;
                }
                let mut next = Vec::with_capacity(results.len().saturating_mul(expanded.len()));
                for prefix in &results {
                    for alt in &expanded {
                        if next.len() >= MAX_BRACE_EXPAND {
                            return Err(
                                "[blocked by --root: complex brace glob expansion is not allowed under --root]"
                                    .to_string(),
                            );
                        }
                        let mut combined = Vec::with_capacity(prefix.len() + alt.len());
                        combined.extend(prefix.iter().cloned());
                        combined.extend(alt.iter().cloned());
                        next.push(combined);
                    }
                }
                results = next;
            }
            other => {
                for r in &mut results {
                    r.push(other.clone());
                }
            }
        }
    }
    Ok(results)
}

fn check_flat_glob_within_root(
    parts: &[WordPart],
    sim_cwd: Option<&Path>,
    root: &Path,
    is_cmd_head: bool,
) -> Result<(), String> {
    if is_cmd_head
        && parts.len() == 1
        && matches!(&parts[0], WordPart::Text(t) if t == "[" || t == "]")
    {
        return Ok(());
    }
    if parts.len() == 1 && matches!(&parts[0], WordPart::Text(t) if t == "[" || t == "]") {
        return Ok(());
    }

    let has_unquoted_glob = parts.iter().any(|p| match p {
        WordPart::Text(t) => t.bytes().any(|b| matches!(b, b'*' | b'?' | b'[')),
        _ => false,
    });
    if !has_unquoted_glob {
        return Ok(());
    }

    let mut pattern_text = String::new();
    for p in parts {
        match p {
            WordPart::Text(t) => pattern_text.push_str(t),
            WordPart::Quoted(inner) => {
                for ip in inner {
                    if let WordPart::Text(t) = ip {
                        for c in t.chars() {
                            if matches!(c, '?' | '*' | '[' | ']') {
                                pattern_text.push('[');
                                pattern_text.push(c);
                                pattern_text.push(']');
                            } else {
                                pattern_text.push(c);
                            }
                        }
                    } else {
                        return Err(
                            "[blocked by --root: dynamic glob expansion is not allowed under --root]"
                                .to_string(),
                        );
                    }
                }
            }
            WordPart::Tilde => {
                return Err(
                    "[blocked by --root: tilde glob expansion is not allowed under --root]"
                        .to_string(),
                );
            }
            WordPart::Variable(_) | WordPart::Command(_) => {
                return Err(
                    "[blocked by --root: dynamic glob expansion is not allowed under --root]"
                        .to_string(),
                );
            }
            WordPart::Brace(_) => {}
        }
    }

    let first_glob = pattern_text
        .find(['*', '?', '['])
        .unwrap_or(pattern_text.len());
    let after_glob = &pattern_text[first_glob..];
    if pattern_text.split(['/', '\\']).any(|seg| seg == "..") {
        return Err(
            "[blocked by --root: parent traversal inside glob is not allowed under --root]"
                .to_string(),
        );
    }
    let _ = after_glob;

    let static_prefix = &pattern_text[..first_glob];
    let lower_prefix = static_prefix.to_ascii_lowercase();
    if lower_prefix.starts_with("http://") || lower_prefix.starts_with("https://") {
        if sim_cwd.is_none() {
            return Err(
                "[blocked by --root: URL/glob after dynamic/conditional cd is not allowed under --root]"
                    .to_string(),
            );
        }
        return Ok(());
    }
    let dir_prefix = match static_prefix.rfind(['/', '\\']) {
        Some(idx) => &static_prefix[..=idx],
        None => ".",
    };
    let norm_prefix = normalize_windows_path(dir_prefix);
    let is_abs = norm_prefix.is_absolute()
        || matches!(
            norm_prefix.components().next(),
            Some(std::path::Component::Prefix(_))
        );
    let cand = if is_abs {
        norm_prefix
    } else if let Some(cur) = sim_cwd {
        cur.join(norm_prefix)
    } else {
        return Err(
            "[blocked by --root: relative glob after dynamic/conditional cd is not allowed under --root]"
                .to_string(),
        );
    };
    check_path_within_root_access(root, &cand, PathAccess::Read)?;
    Ok(())
}

fn check_word_globs_within_root(
    word: &parser::Word,
    sim_cwd: Option<&Path>,
    root: &Path,
    is_cmd_head: bool,
) -> Result<(), String> {
    let expanded = expand_word_parts_for_root_glob(word.parts())?;
    for parts in expanded {
        check_flat_glob_within_root(&parts, sim_cwd, root, is_cmd_head)?;
    }
    Ok(())
}

pub(super) fn collect_ast_commands(
    list: &SequentialList,
    cwd: &Path,
    root: Option<&Path>,
    info: &mut AstWalkInfo,
) -> Result<(), String> {
    if info.sim_cwd.is_none() {
        info.sim_cwd = Some(cwd.to_path_buf());
    }
    if list.items.len() == 1 {
        if let Sequence::Pipeline(p) = &list.items[0].sequence {
            if let PipelineInner::Command(c) = &p.inner {
                if c.redirect.is_none() {
                    if let CommandInner::Simple(s) = &c.inner {
                        let first_lower = s
                            .args
                            .first()
                            .and_then(literal_word_text)
                            .map(|v| v.to_ascii_lowercase());
                        if first_lower.as_deref() == Some("fetch") {
                            info.is_single_fetch = true;
                        }
                    }
                }
            }
        }
    }
    collect_ast_commands_inner(list, cwd, root, info, false)
}

fn collect_ast_commands_inner(
    list: &SequentialList,
    cwd: &Path,
    root: Option<&Path>,
    info: &mut AstWalkInfo,
    may_continue_on_fail: bool,
) -> Result<(), String> {
    for (idx, item) in list.items.iter().enumerate() {
        let item_may_continue = may_continue_on_fail || (idx + 1 < list.items.len());
        collect_sequence_inner(&item.sequence, cwd, root, info, item_may_continue)?;
    }
    Ok(())
}

fn collect_sequence_inner(
    seq: &Sequence,
    cwd: &Path,
    root: Option<&Path>,
    info: &mut AstWalkInfo,
    may_continue_on_fail: bool,
) -> Result<(), String> {
    match seq {
        Sequence::ShellVar(ev) => {
            if root.is_some() && ev.name.eq_ignore_ascii_case("PWD") {
                return Err(
                    "[blocked by --root: direct PWD assignment is not allowed under --root]"
                        .to_string(),
                );
            }
            if ev.name.bytes().any(|b| b.is_ascii_lowercase()) {
                if info.subst_depth > 0 {
                    return Err(format!(
                        "lowercase assignment `{}=` inside $(...) is not supported: use an UPPERCASE name",
                        ev.name
                    ));
                }
                let upper = ev.name.to_ascii_uppercase();
                if upper == "PWD"
                    || std::env::var_os(&ev.name).is_some()
                    || info.extra_env_upper.contains(&upper)
                {
                    return Err(format!(
                        "`{}=` collides with an environment variable (names are case-insensitive on Windows): use another name, or `export` to override it",
                        ev.name
                    ));
                }
            }
            info.has_builtin = true;
            if let Some(r) = root {
                check_word_globs_within_root(&ev.value, info.sim_cwd.as_deref(), r, false)?;
            }
            collect_word_subcommands(&ev.value, cwd, root, info)?;
        }
        Sequence::Pipeline(p) => collect_pipeline_inner(&p.inner, cwd, root, info)?,
        Sequence::BooleanList(b) => {
            let before = info.sim_cwd.clone();
            match b.op {
                parser::BooleanListOperator::And => {
                    collect_sequence_inner(&b.current, cwd, root, info, false)?;
                    collect_sequence_inner(&b.next, cwd, root, info, may_continue_on_fail)?;
                    if may_continue_on_fail && info.sim_cwd != before {
                        info.sim_cwd = None;
                    }
                }
                parser::BooleanListOperator::Or => {
                    collect_sequence_inner(&b.current, cwd, root, info, true)?;
                    if info.sim_cwd != before {
                        info.sim_cwd = None;
                    }
                    collect_sequence_inner(&b.next, cwd, root, info, may_continue_on_fail)?;
                    if info.sim_cwd != before {
                        info.sim_cwd = None;
                    }
                }
            }
        }
    }
    Ok(())
}

fn collect_pipeline_inner(
    inner: &PipelineInner,
    cwd: &Path,
    root: Option<&Path>,
    info: &mut AstWalkInfo,
) -> Result<(), String> {
    match inner {
        PipelineInner::Command(c) => {
            check_redirect_within_root(&c.redirect, info.sim_cwd.as_deref(), root)?;
            if let CommandInner::Simple(s) = &c.inner {
                let first_lower = s
                    .args
                    .first()
                    .and_then(literal_word_text)
                    .map(|v| v.to_ascii_lowercase());
                if first_lower.as_deref() == Some("fetch") {
                    info.has_unpiped_fetch = true;
                }
            }
            collect_command(&c.inner, cwd, root, info)?;
        }
        PipelineInner::PipeSequence(ps) => {
            let saved_cwd = info.sim_cwd.clone();
            check_redirect_within_root(&ps.current.redirect, saved_cwd.as_deref(), root)?;
            if let CommandInner::Simple(s) = &ps.current.inner {
                let first_lower = s
                    .args
                    .first()
                    .and_then(literal_word_text)
                    .map(|v| v.to_ascii_lowercase());
                if first_lower.as_deref() == Some("fetch") {
                    let arg_key: Vec<String> = s
                        .args
                        .iter()
                        .skip(1)
                        .filter_map(literal_word_text)
                        .collect();
                    let head_limit = parse_head_limit_from_pipeline(&ps.next);
                    info.fetch_pipes.push((arg_key, true, head_limit));
                }
            }
            collect_command(&ps.current.inner, cwd, root, info)?;
            info.sim_cwd = saved_cwd.clone();
            collect_pipeline_inner(&ps.next, cwd, root, info)?;
            info.sim_cwd = saved_cwd;
        }
    }
    Ok(())
}

fn collect_command(
    inner: &CommandInner,
    cwd: &Path,
    root: Option<&Path>,
    info: &mut AstWalkInfo,
) -> Result<(), String> {
    match inner {
        CommandInner::Simple(simple) => {
            for ev in &simple.env_vars {
                if root.is_some() && ev.name.eq_ignore_ascii_case("PWD") {
                    return Err(
                        "[blocked by --root: direct PWD assignment is not allowed under --root]"
                            .to_string(),
                    );
                }
                if let Some(r) = root {
                    check_word_globs_within_root(&ev.value, info.sim_cwd.as_deref(), r, false)?;
                }
                collect_word_subcommands(&ev.value, cwd, root, info)?;
            }
            for (idx, w) in simple.args.iter().enumerate() {
                if let Some(r) = root {
                    check_word_globs_within_root(w, info.sim_cwd.as_deref(), r, idx == 0)?;
                }
                collect_word_subcommands(w, cwd, root, info)?;
            }
            if let Some(first) = simple.args.first() {
                if let Some(name) = literal_word_text(first) {
                    if is_builtin_name(&name) {
                        info.has_builtin = true;
                        let lower = name.to_ascii_lowercase();
                        if name != lower {
                            info.builtin_aliases.insert(name.clone());
                        }
                        if let Some(r) = root {
                            if lower == "export" {
                                for arg_w in simple.args.iter().skip(1) {
                                    if let Some(raw) = literal_word_text(arg_w) {
                                        let var_name = raw.split('=').next().unwrap_or("");
                                        if var_name.eq_ignore_ascii_case("PWD") {
                                            return Err(
                                                "[blocked by --root: cannot export PWD under --root]"
                                                    .to_string(),
                                            );
                                        }
                                    } else {
                                        info.sim_cwd = None;
                                    }
                                }
                            } else if lower == "cd" {
                                if simple.args.len() == 1 {
                                    info.sim_cwd = Some(r.to_path_buf());
                                } else if simple.args.len() == 2 {
                                    if let Some(raw) = literal_word_text(&simple.args[1]) {
                                        if raw == "-" {
                                            info.sim_cwd = None;
                                        } else if let Some(ref cur) = info.sim_cwd {
                                            let cand = resolve_arg_path(cur, &raw);
                                            if let Ok(ok_dir) =
                                                check_path_within_root_access(r, &cand, PathAccess::Read)
                                            {
                                                if ok_dir.is_dir() {
                                                    info.sim_cwd = canonicalize_clean(&ok_dir).ok();
                                                } else {
                                                    info.sim_cwd = None;
                                                }
                                            } else {
                                                info.sim_cwd = None;
                                            }
                                        }
                                    } else {
                                        info.sim_cwd = None;
                                    }
                                } else {
                                    info.sim_cwd = None;
                                }
                            }
                        }
                    } else if !info.externals.contains(&name) {
                        info.externals.push(name);
                    }
                } else {
                    info.sim_cwd = None;
                }
            }
        }
        CommandInner::Subshell(sub) => {
            let saved_cwd = info.sim_cwd.clone();
            collect_ast_commands_inner(sub, cwd, root, info, false)?;
            info.sim_cwd = saved_cwd;
        }
    }
    Ok(())
}

fn collect_word_parts_subcommands(
    parts: &[WordPart],
    cwd: &Path,
    root: Option<&Path>,
    info: &mut AstWalkInfo,
) -> Result<(), String> {
    for part in parts {
        match part {
            WordPart::Command(sub) => {
                let saved_cwd = info.sim_cwd.clone();
                info.subst_depth += 1;
                let res = collect_ast_commands_inner(sub, cwd, root, info, false);
                info.subst_depth -= 1;
                info.sim_cwd = saved_cwd;
                res?;
            }
            WordPart::Quoted(inner) => {
                collect_word_parts_subcommands(inner, cwd, root, info)?;
            }
            WordPart::Brace(words) => {
                for w in words {
                    collect_word_subcommands(w, cwd, root, info)?;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn collect_word_subcommands(
    word: &parser::Word,
    cwd: &Path,
    root: Option<&Path>,
    info: &mut AstWalkInfo,
) -> Result<(), String> {
    collect_word_parts_subcommands(word.parts(), cwd, root, info)
}

/// `deno_task_shell` uppercases variable names on read (`get_var`) and `export`,
/// whereas `Sequence::ShellVar` stores them verbatim. Uppercasing assignment names
/// keeps `$name` expansion consistent on Windows.
pub(super) fn uppercase_var_names(list: &mut SequentialList) {
    for item in &mut list.items {
        uppercase_sequence(&mut item.sequence);
    }
}

fn uppercase_sequence(seq: &mut Sequence) {
    match seq {
        Sequence::ShellVar(ev) => ev.name.make_ascii_uppercase(),
        Sequence::Pipeline(p) => uppercase_pipeline(&mut p.inner),
        Sequence::BooleanList(b) => {
            uppercase_sequence(&mut b.current);
            uppercase_sequence(&mut b.next);
        }
    }
}

fn uppercase_pipeline(inner: &mut PipelineInner) {
    match inner {
        PipelineInner::Command(c) => {
            if let CommandInner::Subshell(sub) = &mut c.inner {
                uppercase_var_names(sub);
            }
        }
        PipelineInner::PipeSequence(ps) => {
            if let CommandInner::Subshell(sub) = &mut ps.current.inner {
                uppercase_var_names(sub);
            }
            uppercase_pipeline(&mut ps.next);
        }
    }
}

pub(super) fn rewrite_dynamic_commands(list: &mut SequentialList) {
    for item in &mut list.items {
        rewrite_dyn_sequence(&mut item.sequence);
    }
}

fn rewrite_dyn_sequence(seq: &mut Sequence) {
    match seq {
        Sequence::ShellVar(_) => {}
        Sequence::Pipeline(p) => rewrite_dyn_pipeline(&mut p.inner),
        Sequence::BooleanList(b) => {
            rewrite_dyn_sequence(&mut b.current);
            rewrite_dyn_sequence(&mut b.next);
        }
    }
}

fn rewrite_dyn_pipeline(inner: &mut PipelineInner) {
    match inner {
        PipelineInner::Command(c) => rewrite_dyn_command(&mut c.inner),
        PipelineInner::PipeSequence(ps) => {
            rewrite_dyn_command(&mut ps.current.inner);
            rewrite_dyn_pipeline(&mut ps.next);
        }
    }
}

fn rewrite_dyn_command(inner: &mut CommandInner) {
    match inner {
        CommandInner::Simple(simple) => {
            if let Some(first) = simple.args.first() {
                if literal_word_text(first).is_none() {
                    simple.args.insert(0, parser::Word::new_word(DYN_EXEC_INTERNAL));
                }
            }
        }
        CommandInner::Subshell(sub) => rewrite_dynamic_commands(sub),
    }
}

pub(super) fn literal_word_text(word: &parser::Word) -> Option<String> {
    let mut s = String::new();
    for part in word.parts() {
        match part {
            WordPart::Text(t) => s.push_str(t),
            WordPart::Quoted(inner) => {
                for p in inner {
                    if let WordPart::Text(t) = p {
                        s.push_str(t);
                    } else {
                        return None;
                    }
                }
            }
            _ => return None,
        }
    }
    Some(s)
}

pub(super) fn literal_argv_word(word: &parser::Word) -> Option<String> {
    let mut out = String::new();
    for part in word.parts() {
        match part {
            WordPart::Text(t) if !t.bytes().any(|b| matches!(b, b'*' | b'?' | b'[')) => {
                out.push_str(t)
            }
            WordPart::Quoted(inner) => {
                for p in inner {
                    if let WordPart::Text(t) = p {
                        out.push_str(t);
                    } else {
                        return None;
                    }
                }
            }
            _ => return None,
        }
    }
    Some(out)
}

pub(super) fn literal_simple_command(list: &SequentialList) -> Option<(String, Vec<String>)> {
    let [item] = list.items.as_slice() else {
        return None;
    };
    if item.is_async {
        return None;
    }
    let Sequence::Pipeline(p) = &item.sequence else {
        return None;
    };
    if p.negated {
        return None;
    }
    let PipelineInner::Command(c) = &p.inner else {
        return None;
    };
    if c.redirect.is_some() {
        return None;
    }
    let CommandInner::Simple(s) = &c.inner else {
        return None;
    };
    if !s.env_vars.is_empty() || s.args.is_empty() {
        return None;
    }
    let mut args = Vec::with_capacity(s.args.len());
    for w in &s.args {
        args.push(literal_argv_word(w)?);
    }
    Some((args.remove(0), args))
}
