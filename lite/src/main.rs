mod batch;

mod compat;
mod digest;
mod output;
mod tools;
mod web;

use rmcp::{
    handler::server::tool::ToolRouter,
    model::{ServerCapabilities, ServerConfig},
    tool_handler, ServerHandler, ServiceExt,
};
use std::{env, fs, os::fd::OwnedFd, path::PathBuf, sync::Arc};

struct Lite {
    #[allow(dead_code)]
    tool_router: ToolRouter<Self>,
    root: PathBuf,
    #[allow(dead_code)]
    raw_root: PathBuf,
    #[allow(dead_code)]
    root_fd: Arc<OwnedFd>,
}

#[tool_handler]
impl ServerHandler for Lite {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build()).with_server_info(
            rmcp::model::Implementation::new("fastsh-lite", env!("CARGO_PKG_VERSION")),
        )
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let mut args = env::args().skip(1);
    let mut root = None;
    while let Some(a) = args.next() {
        if a == "--root" {
            match args.next() {
                Some(value) if !value.is_empty() => root = Some(PathBuf::from(value)),
                _ => {
                    eprintln!("--root requires a non-empty value");
                    std::process::exit(2);
                }
            }
        }
    }
    let cwd = env::current_dir()?;
    let env_root = env::var_os("FASTSH_ROOT").filter(|value| !value.is_empty());
    if env::var_os("FASTSH_ROOT").is_some() && env_root.is_none() {
        eprintln!("--root requires a non-empty value");
        std::process::exit(2);
    }
    let raw_root = root
        .or_else(|| env_root.map(PathBuf::from))
        .unwrap_or_else(|| cwd.clone());
    let raw_root = if raw_root.is_absolute() {
        raw_root
    } else {
        cwd.join(raw_root)
    };
    let canonical_root = fs::canonicalize(&raw_root)?;
    anyhow::ensure!(canonical_root.is_dir(), "--root must be a directory");
    let root_fd = Arc::new(tools::open_root_dir(&canonical_root)?);
    let lite = Lite {
        tool_router: Lite::tool_router(),
        root: canonical_root,
        raw_root,
        root_fd,
    };
    lite.serve(rmcp::transport::stdio())
        .await?
        .waiting()
        .await?;
    Ok(())
}
