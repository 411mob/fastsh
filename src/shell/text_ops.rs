use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use deno_task_shell::{
    ExecuteResult, ShellCommand, ShellCommandContext, ShellPipeReader, ShellPipeWriter,
};
use futures::future::LocalBoxFuture;
use futures::FutureExt;
use grep_matcher::{Captures, Matcher};
use grep_regex::RegexMatcherBuilder;

use crate::args::{FlagSpec, ParseOptions, PosixArgParser};
use crate::diff::{self, DiffOp};
use crate::workspace_cache;

use super::fence::{check_path_within_root_access, ExecCtx, PathAccess};
use super::fs_ops::{arg_strings, read_text_inputs};

// ============================================================================
// Built-in: `sort`
// ============================================================================

const SORT_FLAGS: &[FlagSpec] = &[
    FlagSpec::flag("reverse", Some('r'), Some("reverse")),
    FlagSpec::flag("numeric", Some('n'), Some("numeric-sort")),
    FlagSpec::flag("human", Some('h'), Some("human-numeric-sort")),
    FlagSpec::flag("unique", Some('u'), Some("unique")),
    FlagSpec::flag("ignore_case", Some('f'), Some("ignore-case")),
    FlagSpec::str("key", Some('k'), Some("key")),
    FlagSpec::str("field_sep", Some('t'), Some("field-separator")),
];

pub(super) struct SortCommand {
    pub ctx: ExecCtx,
}

impl ShellCommand for SortCommand {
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
                run_sort_sync(&args, &cwd, &ctx, stdin, &mut stdout, &mut stderr)
            })
            .await
            .unwrap_or(2);
            ExecuteResult::from_exit_code(code)
        }
        .boxed_local()
    }
}

fn leading_numeric_prefix(s: &str) -> f64 {
    let trimmed = s.trim_start();
    let mut end = 0;
    let mut seen_digit = false;
    let mut seen_dot = false;
    for (idx, ch) in trimmed.char_indices() {
        if idx == 0 && (ch == '-' || ch == '+') {
            end = idx + ch.len_utf8();
        } else if ch.is_ascii_digit() {
            seen_digit = true;
            end = idx + 1;
        } else if ch == '.' && !seen_dot {
            seen_dot = true;
            end = idx + 1;
        } else {
            break;
        }
    }
    if !seen_digit {
        return 0.0;
    }
    trimmed[..end].parse::<f64>().unwrap_or(0.0)
}

fn parse_human_sort_num(s: &str) -> f64 {
    let trimmed = s.trim_start();
    let mut end = 0;
    for (idx, ch) in trimmed.char_indices() {
        if (idx == 0 && (ch == '-' || ch == '+')) || ch.is_ascii_digit() || ch == '.' {
            end = idx + ch.len_utf8();
        } else {
            break;
        }
    }
    if end == 0 {
        return 0.0;
    }
    let base = trimmed[..end].parse::<f64>().unwrap_or(0.0);
    let mul = match trimmed[end..].chars().next().map(|c| c.to_ascii_uppercase()) {
        Some('K') => 1024.0,
        Some('M') => 1024.0 * 1024.0,
        Some('G') => 1024.0 * 1024.0 * 1024.0,
        Some('T') => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        _ => 1.0,
    };
    base * mul
}

fn sort_key_slice(line: &str, key_col: Option<usize>, field_sep: Option<char>) -> &str {
    let Some(k) = key_col else {
        return line;
    };
    let idx = k.saturating_sub(1);
    match field_sep {
        Some(sep) => line.split(sep).nth(idx).unwrap_or(""),
        None => line.split_whitespace().nth(idx).unwrap_or(""),
    }
}

struct SortItem {
    line: String,
    key_start: usize,
    key_end: usize,
    num: f64,
}

fn sort_key_span(line: &str, key_col: Option<usize>, field_sep: Option<char>) -> (usize, usize) {
    if key_col.is_none() {
        return (0, line.len());
    }
    let key = sort_key_slice(line, key_col, field_sep);
    let start = (key.as_ptr() as usize).wrapping_sub(line.as_ptr() as usize);
    if start.saturating_add(key.len()) > line.len() {
        (0, 0)
    } else {
        (start, start + key.len())
    }
}

fn parse_sort_key_spec(
    spec: &str,
    key_col: &mut Option<usize>,
    numeric: &mut bool,
    reverse: &mut bool,
    human: &mut bool,
    ignore_case: &mut bool,
) -> Result<(), String> {
    let mut parts = spec.split(',');
    let start = parts.next().unwrap_or("");
    let digits_end = start
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(start.len());
    let col = start[..digits_end]
        .parse::<usize>()
        .ok()
        .filter(|&n| n > 0)
        .ok_or_else(|| format!("sort: invalid key specification '{spec}'"))?;
    *key_col = Some(col);
    for part in std::iter::once(&start[digits_end..]).chain(parts) {
        for ch in part.chars() {
            match ch {
                '0'..='9' | '.' | 'b' => {}
                'n' => *numeric = true,
                'r' => *reverse = true,
                'h' => *human = true,
                'f' => *ignore_case = true,
                other => {
                    return Err(format!("sort: unsupported key modifier '-{other}' in '{spec}'"));
                }
            }
        }
    }
    Ok(())
}

pub(super) fn run_sort_sync(
    args: &[String],
    cwd: &Path,
    ctx: &ExecCtx,
    stdin: ShellPipeReader,
    stdout: &mut ShellPipeWriter,
    stderr: &mut ShellPipeWriter,
) -> i32 {
    let parsed = match PosixArgParser::parse("sort", SORT_FLAGS, args, ParseOptions::default()) {
        Ok(p) => p,
        Err(msg) => {
            let _ = stderr.write_line(&msg);
            return 2;
        }
    };
    let mut reverse = parsed.has("reverse");
    let mut numeric = parsed.has("numeric");
    let mut human = parsed.has("human");
    let unique = parsed.has("unique");
    let mut ignore_case = parsed.has("ignore_case");
    let mut key_col: Option<usize> = None;
    let field_sep = parsed
        .last_str("field_sep")
        .and_then(|v| v.chars().next());

    for k in parsed.strs("key") {
        if let Err(msg) = parse_sort_key_spec(
            k,
            &mut key_col,
            &mut numeric,
            &mut reverse,
            &mut human,
            &mut ignore_case,
        ) {
            let _ = stderr.write_line(&msg);
            return 2;
        }
    }
    let files = parsed.into_positionals();

    let lines = match read_text_inputs(&files, cwd, ctx, &stdin, "sort", stderr) {
        Ok(l) => l,
        Err(c) => return c,
    };
    let mut items: Vec<SortItem> = lines
        .into_iter()
        .map(|line| {
            let (key_start, key_end) = sort_key_span(&line, key_col, field_sep);
            let key = &line[key_start..key_end];
            let num = if human {
                parse_human_sort_num(key)
            } else if numeric {
                leading_numeric_prefix(key)
            } else {
                0.0
            };
            SortItem {
                line,
                key_start,
                key_end,
                num,
            }
        })
        .collect();

    items.sort_by(|a, b| {
        let ka = &a.line[a.key_start..a.key_end];
        let kb = &b.line[b.key_start..b.key_end];
        let ord = if human {
            a.num.total_cmp(&b.num).then_with(|| a.line.cmp(&b.line))
        } else if numeric {
            a.num.total_cmp(&b.num).then_with(|| {
                if ignore_case {
                    ka.to_ascii_lowercase().cmp(&kb.to_ascii_lowercase())
                } else {
                    ka.cmp(kb)
                }
            })
        } else if ignore_case {
            ka.to_ascii_lowercase().cmp(&kb.to_ascii_lowercase())
        } else {
            ka.cmp(kb)
        };
        if reverse { ord.reverse() } else { ord }
    });

    if unique {
        items.dedup_by(|a, b| {
            if human || numeric {
                a.num == b.num
            } else if ignore_case {
                a.line[a.key_start..a.key_end].eq_ignore_ascii_case(&b.line[b.key_start..b.key_end])
            } else {
                a.line[a.key_start..a.key_end] == b.line[b.key_start..b.key_end]
            }
        });
    }

    if !items.is_empty() {
        let mut out = items
            .iter()
            .map(|item| item.line.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        out.push('\n');
        let _ = stdout.write_all(out.as_bytes());
    }
    0
}

// ============================================================================
// Built-in: `uniq`
// ============================================================================

const UNIQ_FLAGS: &[FlagSpec] = &[
    FlagSpec::flag("count", Some('c'), Some("count")),
    FlagSpec::flag("repeated", Some('d'), Some("repeated")),
    FlagSpec::flag("unique", Some('u'), Some("unique")),
    FlagSpec::flag("ignore_case", Some('i'), Some("ignore-case")),
];

pub(super) struct UniqCommand {
    pub ctx: ExecCtx,
}

impl ShellCommand for UniqCommand {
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
                run_uniq_sync(&args, &cwd, &ctx, stdin, &mut stdout, &mut stderr)
            })
            .await
            .unwrap_or(2);
            ExecuteResult::from_exit_code(code)
        }
        .boxed_local()
    }
}

pub(super) fn run_uniq_sync(
    args: &[String],
    cwd: &Path,
    ctx: &ExecCtx,
    stdin: ShellPipeReader,
    stdout: &mut ShellPipeWriter,
    stderr: &mut ShellPipeWriter,
) -> i32 {
    let parsed = match PosixArgParser::parse("uniq", UNIQ_FLAGS, args, ParseOptions::default()) {
        Ok(p) => p,
        Err(msg) => {
            let _ = stderr.write_line(&msg);
            return 2;
        }
    };
    let show_count = parsed.has("count");
    let only_dups = parsed.has("repeated");
    let only_unique = parsed.has("unique");
    let ignore_case = parsed.has("ignore_case");
    let files = parsed.into_positionals();

    let input_files: Vec<String> = files.into_iter().take(1).collect();
    let lines = match read_text_inputs(&input_files, cwd, ctx, &stdin, "uniq", stderr) {
        Ok(l) => l,
        Err(c) => return c,
    };

    let mut groups: Vec<(String, usize)> = Vec::new();
    for line in lines {
        let same = groups.last().is_some_and(|(prev, _)| {
            if ignore_case {
                prev.eq_ignore_ascii_case(&line)
            } else {
                prev == &line
            }
        });
        if same {
            if let Some(last) = groups.last_mut() {
                last.1 += 1;
            }
        } else {
            groups.push((line, 1));
        }
    }

    let mut out = String::new();
    for (line, count) in groups {
        if only_dups && count < 2 {
            continue;
        }
        if only_unique && count > 1 {
            continue;
        }
        if show_count {
            out.push_str(&format!("{count:>7} {line}\n"));
        } else {
            out.push_str(&format!("{line}\n"));
        }
    }
    if !out.is_empty() {
        let _ = stdout.write_all(out.as_bytes());
    }
    0
}

// ============================================================================
// Built-in: `sed` (line/range print, deletion, regex s/// substitution)
// ============================================================================

const SED_FLAGS: &[FlagSpec] = &[
    FlagSpec::flag("quiet", Some('n'), Some("quiet")).with_aliases(&["silent"]),
    FlagSpec::flag("extended", Some('E'), Some("regexp-extended")),
    FlagSpec::flag("extended", Some('r'), None),
    FlagSpec::opt_str("in_place", Some('i'), Some("in-place")),
    FlagSpec::str("expression", Some('e'), Some("expression")),
];

pub(super) struct SedCommand {
    pub ctx: ExecCtx,
}

impl ShellCommand for SedCommand {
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
                run_sed_sync(&args, &cwd, &ctx, stdin, &mut stdout, &mut stderr)
            })
            .await
            .unwrap_or(2);
            ExecuteResult::from_exit_code(code)
        }
        .boxed_local()
    }
}

#[derive(Clone)]
enum SedAddr {
    All,
    Line(usize),
    Last,
    Range(usize, Option<usize>),
    Regex(grep_regex::RegexMatcher),
}

impl SedAddr {
    fn matches(&self, lnum: usize, total_lines: usize, line: &str) -> bool {
        match self {
            Self::All => true,
            Self::Line(n) => lnum == *n,
            Self::Last => lnum == total_lines,
            Self::Range(start, end) => lnum >= *start && end.map(|e| lnum <= e).unwrap_or(true),
            Self::Regex(m) => m.is_match(line.as_bytes()).unwrap_or(false),
        }
    }
}

enum SedAction {
    Print,
    Delete,
    Sub {
        matcher: grep_regex::RegexMatcher,
        repl: String,
        global: bool,
        print_on_match: bool,
    },
}

struct SedRule {
    addr: SedAddr,
    action: SedAction,
}

fn parse_sed_addr_prefix(s: &str) -> Result<(SedAddr, &str), String> {
    let trimmed = s.trim_start();
    if trimmed.is_empty() {
        return Err("empty sed command".to_string());
    }
    if let Some(rest_after_slash) = trimmed.strip_prefix('/') {
        let mut pat = String::new();
        let mut chars = rest_after_slash.char_indices();
        let mut end_idx = None;
        while let Some((idx, ch)) = chars.next() {
            if ch == '\\' {
                if let Some((_, next_ch)) = chars.next() {
                    if next_ch != '/' {
                        pat.push('\\');
                    }
                    pat.push(next_ch);
                }
            } else if ch == '/' {
                end_idx = Some(idx + 1);
                break;
            } else {
                pat.push(ch);
            }
        }
        let end = end_idx.ok_or("sed: unterminated regex address")?;
        let matcher = RegexMatcherBuilder::new()
            .build(&pat)
            .map_err(|e| format!("sed: invalid address regex '{pat}': {e}"))?;
        return Ok((SedAddr::Regex(matcher), rest_after_slash[end..].trim_start()));
    }

    if let Some(rest) = trimmed.strip_prefix('$') {
        return Ok((SedAddr::Last, rest.trim_start()));
    }

    let num_end = trimmed
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(trimmed.len());
    if num_end == 0 {
        return Ok((SedAddr::All, trimmed));
    }
    let start_n: usize = trimmed[..num_end]
        .parse()
        .map_err(|_| "sed: invalid line number".to_string())?;
    let rest = trimmed[num_end..].trim_start();
    if let Some(after_comma) = rest.strip_prefix(',') {
        let after_comma = after_comma.trim_start();
        if let Some(rem) = after_comma.strip_prefix('$') {
            return Ok((SedAddr::Range(start_n, None), rem.trim_start()));
        }
        let end_digits = after_comma
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(after_comma.len());
        if end_digits == 0 {
            return Err("sed: invalid range end".to_string());
        }
        let end_n: usize = after_comma[..end_digits]
            .parse()
            .map_err(|_| "sed: invalid range end".to_string())?;
        return Ok((
            SedAddr::Range(start_n, Some(end_n)),
            after_comma[end_digits..].trim_start(),
        ));
    }
    Ok((SedAddr::Line(start_n), rest))
}

fn parse_delimited_part(s: &str, delim: char) -> Result<(String, &str), String> {
    let mut out = String::new();
    let mut chars = s.char_indices();
    while let Some((idx, ch)) = chars.next() {
        if ch == '\\' {
            if let Some((_, next_ch)) = chars.next() {
                if next_ch == delim {
                    out.push(delim);
                } else {
                    out.push('\\');
                    out.push(next_ch);
                }
            } else {
                out.push('\\');
            }
        } else if ch == delim {
            return Ok((out, &s[idx + ch.len_utf8()..]));
        } else {
            out.push(ch);
        }
    }
    Err(format!("sed: unterminated '{delim}' delimiter"))
}

fn bre_to_ere_parens(pat: &str) -> String {
    let mut out = String::with_capacity(pat.len());
    let mut chars = pat.chars().peekable();
    let mut in_class = false;
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some(esc @ ('(' | ')' | '{' | '}' | '+' | '?' | '|')) if !in_class => {
                    out.push(esc)
                }
                Some(next) => {
                    out.push('\\');
                    out.push(next);
                }
                None => out.push('\\'),
            }
        } else if ch == '[' && !in_class {
            in_class = true;
            out.push(ch);
        } else if ch == ']' && in_class {
            in_class = false;
            out.push(ch);
        } else if matches!(ch, '(' | ')' | '{' | '}' | '+' | '?' | '|') && !in_class {
            out.push('\\');
            out.push(ch);
        } else {
            out.push(ch);
        }
    }
    out
}

fn parse_sed_script(script: &str, extended: bool) -> Result<Vec<SedRule>, String> {
    let mut rules = Vec::new();
    let mut rem = script.trim();
    while !rem.is_empty() {
        rem = rem.trim_start_matches([';', ' ', '\t', '\r', '\n']);
        if rem.is_empty() {
            break;
        }
        let (addr, cmd_rest) = parse_sed_addr_prefix(rem)?;
        let Some(first) = cmd_rest.chars().next() else {
            return Err("sed: missing command after address".to_string());
        };
        match first {
            'p' => {
                rules.push(SedRule {
                    addr,
                    action: SedAction::Print,
                });
                rem = &cmd_rest[1..];
            }
            'd' => {
                rules.push(SedRule {
                    addr,
                    action: SedAction::Delete,
                });
                rem = &cmd_rest[1..];
            }
            's' => {
                let after_s = &cmd_rest[1..];
                let delim = after_s
                    .chars()
                    .next()
                    .ok_or("sed: missing delimiter after 's'")?;
                let after_d1 = &after_s[delim.len_utf8()..];
                let (pat, after_pat) = parse_delimited_part(after_d1, delim)?;
                let (repl, after_repl) = parse_delimited_part(after_pat, delim)?;
                let flag_end = after_repl
                    .find(|c: char| !c.is_ascii_alphabetic())
                    .unwrap_or(after_repl.len());
                let flags = &after_repl[..flag_end];
                let mut global = false;
                let mut case_insensitive = false;
                let mut print_on_match = false;
                for f in flags.chars() {
                    match f {
                        'g' => global = true,
                        'i' | 'I' => case_insensitive = true,
                        'p' => print_on_match = true,
                        other => return Err(format!("sed: unsupported s-flag '{other}'")),
                    }
                }
                let regex_pat = if extended {
                    pat.clone()
                } else {
                    bre_to_ere_parens(&pat)
                };
                let matcher = RegexMatcherBuilder::new()
                    .case_insensitive(case_insensitive)
                    .build(&regex_pat)
                    .map_err(|e| format!("sed: invalid pattern '{pat}': {e}"))?;
                rules.push(SedRule {
                    addr,
                    action: SedAction::Sub {
                        matcher,
                        repl,
                        global,
                        print_on_match,
                    },
                });
                rem = &after_repl[flag_end..];
            }
            other => return Err(format!("sed: unsupported command '{other}'")),
        }
    }
    Ok(rules)
}

fn expand_sed_replacement(repl: &str, bytes: &[u8], caps: &impl Captures) -> String {
    let mut out = String::with_capacity(repl.len());
    let mut chars = repl.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '&' {
            if let Some(m) = caps.get(0) {
                out.push_str(&String::from_utf8_lossy(&bytes[m.start()..m.end()]));
            }
        } else if ch == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('&') => out.push('&'),
                Some('\\') => out.push('\\'),
                Some(d) if d.is_ascii_digit() => {
                    let idx = (d as u8 - b'0') as usize;
                    if let Some(m) = caps.get(idx) {
                        out.push_str(&String::from_utf8_lossy(&bytes[m.start()..m.end()]));
                    }
                }
                Some(other) => out.push(other),
                None => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn apply_sed_sub(
    line: &str,
    matcher: &grep_regex::RegexMatcher,
    repl: &str,
    global: bool,
) -> (String, bool) {
    let Ok(mut caps) = matcher.new_captures() else {
        return (line.to_string(), false);
    };
    let mut out = Vec::with_capacity(line.len());
    let mut last_end = 0usize;
    let mut matched = false;
    let bytes = line.as_bytes();

    let _ = matcher.captures_iter(bytes, &mut caps, |c| {
        let Some(full) = c.get(0) else {
            return false;
        };
        if full.start() < last_end || full.end() > bytes.len() {
            return false;
        }
        matched = true;
        out.extend_from_slice(&bytes[last_end..full.start()]);
        out.extend_from_slice(expand_sed_replacement(repl, bytes, c).as_bytes());
        last_end = full.end();
        global
    });

    if !matched {
        return (line.to_string(), false);
    }
    out.extend_from_slice(&bytes[last_end..]);
    (String::from_utf8_lossy(&out).into_owned(), true)
}

pub(super) fn run_sed_sync(
    args: &[String],
    cwd: &Path,
    ctx: &ExecCtx,
    stdin: ShellPipeReader,
    stdout: &mut ShellPipeWriter,
    stderr: &mut ShellPipeWriter,
) -> i32 {
    let parsed = match PosixArgParser::parse("sed", SED_FLAGS, args, ParseOptions::default()) {
        Ok(p) => p,
        Err(msg) => {
            let _ = stderr.write_line(&msg);
            return 2;
        }
    };
    let suppress_default = parsed.has("quiet");
    let extended = parsed.has("extended");
    let in_place = parsed.last_str("in_place").map(str::to_string);
    let mut scripts: Vec<String> = parsed.strs("expression").into_iter().map(str::to_string).collect();
    let mut pos = parsed.into_positionals().into_iter();
    if scripts.is_empty() {
        if let Some(first_script) = pos.next() {
            scripts.push(first_script);
        }
    }
    let files: Vec<String> = pos.collect();

    if scripts.is_empty() {
        let _ = stderr.write_line("sed: missing script");
        return 2;
    }

    let mut rules = Vec::new();
    for sc in &scripts {
        match parse_sed_script(sc, extended) {
            Ok(mut r) => rules.append(&mut r),
            Err(e) => {
                let _ = stderr.write_line(&e);
                return 2;
            }
        }
    }

    let apply_lines = |lines: Vec<String>| -> String {
        let total = lines.len();
        let mut out = String::new();
        for (idx, raw_line) in lines.into_iter().enumerate() {
            let lnum = idx + 1;
            let mut line = raw_line;
            let mut deleted = false;
            for rule in &rules {
                if !rule.addr.matches(lnum, total, &line) {
                    continue;
                }
                match &rule.action {
                    SedAction::Print => {
                        out.push_str(&line);
                        out.push('\n');
                    }
                    SedAction::Delete => {
                        deleted = true;
                        break;
                    }
                    SedAction::Sub {
                        matcher,
                        repl,
                        global,
                        print_on_match,
                    } => {
                        let (new_line, changed) = apply_sed_sub(&line, matcher, repl, *global);
                        line = new_line;
                        if changed && *print_on_match {
                            out.push_str(&line);
                            out.push('\n');
                        }
                    }
                }
            }
            if !deleted && !suppress_default {
                out.push_str(&line);
                out.push('\n');
            }
        }
        out
    };

    if let Some(backup_ext) = in_place {
        if files.is_empty() {
            let _ = stderr.write_line("sed: -i requires at least one file");
            return 2;
        }
        let mut code = 0;
        for f in &files {
            let clean = match ctx.resolve_path(cwd, f, PathAccess::Write) {
                Ok(c) => c,
                Err(msg) => {
                    let _ = stderr.write_line(&msg);
                    code = 1;
                    continue;
                }
            };
            match fs::read_to_string(&clean) {
                Ok(raw) => {
                    if !backup_ext.is_empty() {
                        let mut bak_os = clean.as_os_str().to_os_string();
                        bak_os.push(&backup_ext);
                        let bak_cand = PathBuf::from(bak_os);
                        let bak_path = match ctx.root {
                            Some(ref r) => {
                                match check_path_within_root_access(r, &bak_cand, PathAccess::Write) {
                                    Ok(b) => b,
                                    Err(msg) => {
                                        let _ = stderr.write_line(&msg);
                                        code = 1;
                                        continue;
                                    }
                                }
                            }
                            None => bak_cand,
                        };
                        if let Err(e) = fs::write(&bak_path, raw.as_bytes()) {
                            let _ = stderr.write_line(&format!("sed: {f}{backup_ext}: {e}"));
                            code = 2;
                            continue;
                        }
                        workspace_cache::global().invalidate_file_mutation(&bak_path, true);
                    }
                    let lines: Vec<String> = raw.lines().map(|l| l.to_string()).collect();
                    let updated = apply_lines(lines);
                    if let Err(e) = fs::write(&clean, updated.as_bytes()) {
                        let _ = stderr.write_line(&format!("sed: {f}: {e}"));
                        code = 2;
                    } else {
                        workspace_cache::global().invalidate_file_mutation(&clean, false);
                    }
                }
                Err(e) => {
                    let _ = stderr.write_line(&format!("sed: {f}: {e}"));
                    code = 2;
                }
            }
        }
        return code;
    }

    let lines = match read_text_inputs(&files, cwd, ctx, &stdin, "sed", stderr) {
        Ok(l) => l,
        Err(c) => return c,
    };

    let out = apply_lines(lines);
    if !out.is_empty() {
        let _ = stdout.write_all(out.as_bytes());
    }
    0
}

// ============================================================================
// Built-in: `diff` (Myers linear-space unified diff)
// ============================================================================

const DIFF_FLAGS: &[FlagSpec] = &[
    FlagSpec::flag("unified", Some('u'), Some("unified")),
    FlagSpec::flag("new_file", Some('N'), Some("new-file")),
    FlagSpec::flag("brief", Some('q'), Some("brief")),
    FlagSpec::flag("ignore_case", Some('i'), Some("ignore-case")),
    FlagSpec::flag("ignore_ws", Some('b'), Some("ignore-space-change")),
    FlagSpec::flag("ignore_ws", Some('w'), Some("ignore-all-space")),
    FlagSpec::usize_range("context", Some('U'), None, 0, usize::MAX),
];

pub(super) struct DiffCommand {
    pub ctx: ExecCtx,
}

impl ShellCommand for DiffCommand {
    fn execute(&self, context: ShellCommandContext) -> LocalBoxFuture<'static, ExecuteResult> {
        self.ctx.stats.used_builtin.store(true, Ordering::Relaxed);
        let ctx = self.ctx.clone();
        async move {
            let args = arg_strings(&context.args);
            let cwd = context.state.cwd().clone();
            let mut stdout = context.stdout;
            let mut stderr = context.stderr;
            let code = tokio::task::spawn_blocking(move || {
                run_diff_sync(&args, &cwd, &ctx, &mut stdout, &mut stderr)
            })
            .await
            .unwrap_or(2);
            ExecuteResult::from_exit_code(code)
        }
        .boxed_local()
    }
}

fn format_unified_hunks(a: &[String], b: &[String], ops: &[DiffOp], ctx: usize) -> String {
    let ctx = ctx.min(100_000);
    let change_indices: Vec<usize> = ops
        .iter()
        .enumerate()
        .filter_map(|(idx, op)| (!matches!(op, DiffOp::Equal(_, _))).then_some(idx))
        .collect();
    if change_indices.is_empty() {
        return String::new();
    }

    let mut groups: Vec<(usize, usize)> = Vec::new();
    for idx in change_indices {
        let start = idx.saturating_sub(ctx);
        let end = idx.saturating_add(ctx).saturating_add(1).min(ops.len());
        if let Some(last) = groups.last_mut() {
            if start <= last.1 {
                last.1 = end;
                continue;
            }
        }
        groups.push((start, end));
    }

    let mut out = String::new();
    for (g_start, g_end) in groups {
        let mut a_before = 0usize;
        let mut b_before = 0usize;
        for op in &ops[..g_start] {
            match *op {
                DiffOp::Equal(_, _) => {
                    a_before += 1;
                    b_before += 1;
                }
                DiffOp::Delete(_) => a_before += 1,
                DiffOp::Insert(_) => b_before += 1,
            }
        }

        let slice = &ops[g_start..g_end];
        let mut a_start = None;
        let mut b_start = None;
        let mut a_count = 0usize;
        let mut b_count = 0usize;
        for op in slice {
            match *op {
                DiffOp::Equal(ai, bi) => {
                    if a_start.is_none() {
                        a_start = Some(ai + 1);
                    }
                    if b_start.is_none() {
                        b_start = Some(bi + 1);
                    }
                    a_count += 1;
                    b_count += 1;
                }
                DiffOp::Delete(ai) => {
                    if a_start.is_none() {
                        a_start = Some(ai + 1);
                    }
                    a_count += 1;
                }
                DiffOp::Insert(bi) => {
                    if b_start.is_none() {
                        b_start = Some(bi + 1);
                    }
                    b_count += 1;
                }
            }
        }
        let sa = if a_count == 0 {
            a_before
        } else {
            a_start.unwrap_or(a_before + 1)
        };
        let sb = if b_count == 0 {
            b_before
        } else {
            b_start.unwrap_or(b_before + 1)
        };
        out.push_str(&format!("@@ -{sa},{a_count} +{sb},{b_count} @@\n"));
        for op in slice {
            match *op {
                DiffOp::Equal(ai, _) => out.push_str(&format!(" {}\n", a[ai])),
                DiffOp::Delete(ai) => out.push_str(&format!("-{}\n", a[ai])),
                DiffOp::Insert(bi) => out.push_str(&format!("+{}\n", b[bi])),
            }
        }
    }
    out
}

pub(super) fn run_diff_sync(
    args: &[String],
    cwd: &Path,
    ctx: &ExecCtx,
    stdout: &mut ShellPipeWriter,
    stderr: &mut ShellPipeWriter,
) -> i32 {
    let parsed = match PosixArgParser::parse("diff", DIFF_FLAGS, args, ParseOptions::default()) {
        Ok(p) => p,
        Err(msg) => {
            let _ = stderr.write_line(&msg);
            return 2;
        }
    };
    let context_lines = parsed.last_usize("context").unwrap_or(3);
    let brief = parsed.has("brief");
    let ignore_case = parsed.has("ignore_case");
    let ignore_ws = parsed.has("ignore_ws");
    let files = parsed.into_positionals();

    if files.len() != 2 {
        let _ = stderr.write_line("diff: expected 2 file arguments (usage: diff [-u] <file1> <file2>)");
        return 2;
    }

    let read_lines = |p: &str, stderr: &mut ShellPipeWriter| -> Result<Vec<String>, i32> {
        let full = match ctx.resolve_path(cwd, p, PathAccess::Read) {
            Ok(resolved) => resolved,
            Err(msg) => {
                let _ = stderr.write_line(&msg);
                return Err(1);
            }
        };
        match workspace_cache::global().read_file_verified(&full) {
            Ok(b) => Ok(String::from_utf8_lossy(&b).lines().map(|l| l.to_string()).collect()),
            Err(e) => {
                let _ = stderr.write_line(&format!("diff: {p}: {e}"));
                Err(2)
            }
        }
    };

    let a_lines = match read_lines(&files[0], stderr) {
        Ok(l) => l,
        Err(c) => return c,
    };
    let b_lines = match read_lines(&files[1], stderr) {
        Ok(l) => l,
        Err(c) => return c,
    };

    let ops = diff::compute_diff_ops(&a_lines, &b_lines, ignore_case, ignore_ws);
    let differs = ops.iter().any(|op| !matches!(op, DiffOp::Equal(_, _)));
    if !differs {
        return 0;
    }

    if brief {
        let _ = stdout.write_line(&format!("Files {} and {} differ", files[0], files[1]));
        return 1;
    }

    let mut out = format!("--- {}\n+++ {}\n", files[0], files[1]);
    out.push_str(&format_unified_hunks(&a_lines, &b_lines, &ops, context_lines));
    let _ = stdout.write_all(out.as_bytes());
    1
}
