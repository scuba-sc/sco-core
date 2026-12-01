// SPDX-License-Identifier: GPL-3.0-only
use std::{borrow::Cow, io, sync::Arc};

use rmcp::{
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, ErrorCode, Implementation,
        ListToolsResult, PaginatedRequestParams, ProtocolVersion, ServerCapabilities, ServerConfig,
        Tool,
    },
    service::RequestContext,
    ErrorData, RoleServer, ServerHandler,
};
use sco_pyjson::Value;

use super::{Backend, BackendError};

pub(super) const SERVER_NAME: &str = "sco-core-mcp";
pub(super) const SERVER_VERSION: &str = "1.1.0";

static VERSIONS: [ProtocolVersion; 2] =
    [ProtocolVersion::V_2026_07_28, ProtocolVersion::V_2025_11_25];

pub(super) struct Handler {
    backend: Arc<dyn Backend>,
    tools: Vec<Tool>,
}

impl Handler {
    pub(super) fn new(backend: Arc<dyn Backend>) -> io::Result<Self> {
        // Definitions are immutable within a process and cover exactly the enabled tools.
        let tools = backend
            .tools()
            .into_iter()
            .map(serde_json::from_value)
            .collect::<Result<_, _>>()
            .map_err(|error| io::Error::other(format!("invalid tool definition: {error}")))?;
        Ok(Self { backend, tools })
    }

    pub(super) fn has_tool(&self, name: &str) -> bool {
        self.tools.iter().any(|tool| tool.name == name)
    }

    pub(super) fn error_result(&self, text: &str) -> Value {
        self.backend.error_result(text)
    }
}

impl ServerHandler for Handler {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_protocol_version(ProtocolVersion::V_2025_11_25)
            .with_server_info(Implementation::new(SERVER_NAME, SERVER_VERSION))
    }

    fn supported_protocol_versions(&self) -> Cow<'static, [ProtocolVersion]> {
        Cow::Borrowed(&VERSIONS)
    }

    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(self.tools.clone()))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let arguments = request.arguments.map(Value::Object);
        // rmcp detaches its request task. In an unwind build, don't strand the
        // guard waiting for a reply from a backend that panicked in that task.
        let value = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.backend.call(&request.name, arguments.as_ref())
        }))
        .map_err(|_| ErrorData::new(ERROR_BRIDGE, "discovery backend panicked", None))?
        .map_err(pack_backend_error)?;
        let result: CallToolResult = serde_json::from_value(value).map_err(|error| {
            ErrorData::new(ERROR_BRIDGE, format!("invalid tool result: {error}"), None)
        })?;
        Ok(result.into())
    }
}

// The typed SDK transport is private. It uses an i32 error code, so reserve one
// value on this link to carry i64 codes and to signal a failure with no RPC reply.
const ERROR_BRIDGE: ErrorCode = ErrorCode(i32::MIN);

fn pack_backend_error(error: BackendError) -> ErrorData {
    let BackendError {
        code,
        message,
        data,
    } = error;
    // rmcp rewrites RESOURCE_NOT_FOUND to INVALID_PARAMS for modern clients.
    if let Some(code) = i32::try_from(code)
        .ok()
        .map(ErrorCode)
        .filter(|code| *code != ERROR_BRIDGE && *code != ErrorCode::RESOURCE_NOT_FOUND)
    {
        return ErrorData::new(code, message, data);
    }
    let mut payload = Vec::with_capacity(1 + usize::from(data.is_some()));
    payload.push(Value::from(code));
    payload.extend(data);
    ErrorData::new(ERROR_BRIDGE, message, Some(Value::Array(payload)))
}

pub(super) fn unpack_error(error: ErrorData) -> io::Result<BackendError> {
    let message = error.message.into_owned();
    if error.code != ERROR_BRIDGE {
        return Ok(BackendError {
            code: i64::from(error.code.0),
            message,
            data: error.data,
        });
    }
    let Some(Value::Array(payload)) = error.data else {
        return Err(io::Error::other(message));
    };
    let mut payload = payload.into_iter();
    let code = payload
        .next()
        .and_then(|value| value.as_i64())
        .ok_or_else(|| io::Error::other("missing backend error code"))?;
    Ok(BackendError {
        code,
        message,
        data: payload.next(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use sco_pyjson::{dumps, loads};

    #[test]
    fn every_tool_definition_round_trips_in_key_order() -> Result<(), Box<dyn std::error::Error>> {
        let definitions = loads(include_bytes!(
            "../../crates/sco-discovery/data/tool-definitions.json"
        ))?;
        let Value::Object(profiles) = definitions else {
            panic!("tool profiles must be an object");
        };
        for (group, definitions) in profiles {
            let Value::Array(definitions) = definitions else {
                panic!("{group} must contain tool definitions");
            };
            for definition in definitions {
                let expected = dumps(&definition);
                let tool: Tool = serde_json::from_value(definition)?;
                let name = tool.name.clone();
                let actual = dumps(&serde_json::to_value(tool)?);
                assert_eq!(expected, actual, "{group}/{name}");
            }
        }
        Ok(())
    }
}
