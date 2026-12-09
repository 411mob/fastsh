mod compat;
#[allow(dead_code)]
mod digest;
#[allow(dead_code)]
mod output;
#[allow(dead_code)]
mod web;

use rmcp::{model::ServerConfig, ServerHandler, ServiceExt};

struct Lite;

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
    Lite.serve(rmcp::transport::stdio())
        .await?
        .waiting()
        .await?;
    Ok(())
}
