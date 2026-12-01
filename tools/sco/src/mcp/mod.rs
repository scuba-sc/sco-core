// SPDX-License-Identifier: GPL-3.0-only
mod guard;
mod server;

use std::{io, process::ExitCode, sync::Arc};

use sco_pyjson::Value;
use tokio::io::{AsyncRead, AsyncWrite};

pub trait Backend: Send + Sync + 'static {
    fn tools(&self) -> Vec<Value>;
    fn call(&self, name: &str, arguments: Option<&Value>) -> Result<Value, BackendError>;
    fn error_result(&self, text: &str) -> Value;
}

pub struct BackendError {
    pub code: i64,
    pub message: String,
    pub data: Option<Value>,
}

pub fn serve_stdio(backend: Arc<dyn Backend>) -> ExitCode {
    let result = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .and_then(|runtime| {
            let result = runtime.block_on(serve(tokio::io::stdin(), tokio::io::stdout(), backend));
            // Tokio cannot cancel the blocking OS read used by stdin.
            runtime.shutdown_background();
            result
        });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("sco-core-mcp: {error}");
            ExitCode::FAILURE
        }
    }
}

pub async fn serve<R, W>(reader: R, writer: W, backend: Arc<dyn Backend>) -> io::Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    guard::serve(reader, writer, backend).await
}
