use std::{fs, path::PathBuf};

use rmcp::{
    handler::server::wrapper::Parameters,
    model::{CallToolResult, ContentBlock},
    schemars::JsonSchema,
    tool, tool_router, ErrorData,
};
use serde::Deserialize;

use crate::{output, web};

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
        let lines = a
            .lines
            .as_deref()
            .map(parse_lines)
            .transpose()
            .map_err(|e| ErrorData::invalid_params(e, None))?;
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
        Ok({
            let mut out = CallToolResult::success(vec![ContentBlock::text(s)]);
            out.is_error = Some(r.exit_code != 0);
            out
        })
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
        let p = crate::compat::shell::check_path_within_root(&self.root, &p)
            .map_err(|e| ErrorData::invalid_params(e, None))?;
        let m = fs::metadata(&p).map_err(|e| ErrorData::invalid_params(e.to_string(), None))?;
        if !m.is_file() || m.len() > 8 * 1024 * 1024 {
            return Err(ErrorData::invalid_params("invalid file", None));
        }
        let text = String::from_utf8_lossy(
            &fs::read(p).map_err(|e| ErrorData::invalid_params(e.to_string(), None))?,
        )
        .into_owned();
        let lines = a
            .lines
            .as_deref()
            .map(parse_lines)
            .transpose()
            .map_err(|e| ErrorData::invalid_params(e, None))?;
        let s = web::digest_local_text(
            text,
            &a.path,
            a.find,
            lines,
            a.max_chars.unwrap_or(web::DEFAULT_FETCH_MAX_CHARS),
        )
        .map_err(|e| ErrorData::invalid_params(e, None))?;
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
