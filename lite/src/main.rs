mod compat;
mod digest;
mod output;
mod tools;
mod web;

use rmcp::{
    handler::server::tool::ToolRouter, model::ServerConfig, tool_handler, ServerHandler, ServiceExt,
};
use std::{env, path::PathBuf};

struct Lite {
    #[allow(dead_code)]
    tool_router: ToolRouter<Self>,
    root: PathBuf,
}

#[tool_handler]
impl ServerHandler for Lite {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::default().with_server_info(rmcp::model::Implementation::new(
            "fastsh-lite",
            env!("CARGO_PKG_VERSION"),
        ))
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let mut args = env::args().skip(1);
    let mut root = None;
    while let Some(a) = args.next() {
        if a == "--root" {
            root = args.next().map(PathBuf::from);
        }
    }
    let p = root
        .or_else(|| env::var_os("FASTSH_ROOT").map(PathBuf::from))
        .unwrap_or(env::current_dir()?);
    let p = std::fs::canonicalize(p)?;
    anyhow::ensure!(p.is_dir(), "--root must be a directory");
    let lite = Lite {
        tool_router: Lite::tool_router(),
        root: p,
    };
    lite.serve(rmcp::transport::stdio())
        .await?
        .waiting()
        .await?;
    Ok(())
}
