use std::{fs, path::PathBuf};

const DIGEST_MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;

use rmcp::{
    handler::server::wrapper::Parameters,
    model::{CallToolResult, ContentBlock},
    schemars::JsonSchema,
    tool, tool_router, ErrorData,
};
use serde::Deserialize;

use crate::{output, web};

fn user_error(msg: impl Into<String>) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(msg.into())])
}

#[derive(Deserialize, JsonSchema)]
pub struct FetchArgs {
    url: String,
    query: Option<String>,
    section: Option<String>,
    find: Option<String>,
    lines: Option<String>,
    fresh: Option<bool>,
    max_chars: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
pub struct DigestArgs {
    path: String,
    find: Option<String>,
    lines: Option<String>,
    max_chars: Option<usize>,
}

pub fn parse_lines(s: &str) -> Result<(usize, usize), String> {
    let (a, b) = s.split_once('-').ok_or("expected A-B")?;
    let a = a.parse::<usize>().map_err(|_| "invalid line")?;
    let b = b.parse::<usize>().map_err(|_| "invalid line")?;
    if a == 0 || b < a {
        return Err("invalid range".into());
    }
    Ok((a, b))
}

#[tool_router(vis = "pub(crate)")]
impl super::Lite {
    #[tool(description = "Fetch a web page")]
    async fn fetch(
        &self,
        Parameters(a): Parameters<FetchArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        let lines = match a.lines.as_deref().map(parse_lines).transpose() {
            Ok(v) => v,
            Err(e) => return Ok(user_error(e)),
        };
        let r = web::fetch_url_with_root(
            web::FetchOptions {
                url: a.url,
                raw: false,
                fresh: a.fresh.unwrap_or(false),
                keep_links: false,
                max_chars: a.max_chars.unwrap_or(web::DEFAULT_FETCH_MAX_CHARS),
                lines,
                find: a.find,
                section: a.section,
                query: a.query,
                timeout_ms: None,
                out_file: None,
            },
            None,
        )
        .await;
        let s = output::cap_mcp_output(
            format!("{}{}", r.stdout, r.stderr),
            output::configured_max_output_bytes(output::DEFAULT_RUN_MAX_OUTPUT_BYTES),
        );
        if r.exit_code != 0 {
            return Ok(user_error(s));
        }
        Ok(CallToolResult::success(vec![ContentBlock::text(s)]))
    }

    #[tool(description = "Digest a local text file")]
    async fn digest(
        &self,
        Parameters(a): Parameters<DigestArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        let p = PathBuf::from(&a.path);
        let p = if p.is_absolute() {
            p
        } else {
            self.root.join(p)
        };
        let p = match crate::compat::shell::check_path_within_root(
            &self.root,
            &p,
            crate::compat::shell::PathAccess::Read,
        ) {
            Ok(p) => p,
            Err(e) => return Ok(user_error(e)),
        };
        let m = match fs::metadata(&p) {
            Ok(m) => m,
            Err(e) => return Ok(user_error(e.to_string())),
        };
        if !m.is_file() || m.len() > DIGEST_MAX_FILE_BYTES {
            return Ok(user_error("invalid file"));
        }
        let bytes = match fs::read(p) {
            Ok(bytes) => bytes,
            Err(e) => return Ok(user_error(e.to_string())),
        };
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let lines = match a.lines.as_deref().map(parse_lines).transpose() {
            Ok(v) => v,
            Err(e) => return Ok(user_error(e)),
        };
        let structural = if a.find.is_none() && lines.is_none() {
            web::structural_digest_if_needed(
                &text,
                a.max_chars.unwrap_or(web::DEFAULT_FETCH_MAX_CHARS),
                output::configured_max_output_bytes(output::DEFAULT_RUN_MAX_OUTPUT_BYTES),
            )
        } else {
            None
        };
        let s = if let Some(s) = structural {
            Ok(s)
        } else {
            web::digest_local_text(
                text,
                &a.path,
                a.find,
                lines,
                a.max_chars.unwrap_or(web::DEFAULT_FETCH_MAX_CHARS),
            )
        };
        let s = match s {
            Ok(s) => s,
            Err(e) => return Ok(user_error(e.to_string())),
        };
        Ok(CallToolResult::success(vec![ContentBlock::text(
            output::cap_mcp_output(
                s,
                output::configured_max_output_bytes(output::DEFAULT_RUN_MAX_OUTPUT_BYTES),
            ),
        )]))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn lines() {
        assert_eq!(super::parse_lines("12-40").unwrap(), (12, 40));
        assert!(super::parse_lines("0-2").is_err());
    }
}
