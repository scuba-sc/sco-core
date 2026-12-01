// SPDX-License-Identifier: GPL-3.0-only
use std::{
    future::{ready, Future},
    io,
    sync::Arc,
};

use rmcp::{
    model::{
        CallToolRequest, CallToolRequestParams, ClientCapabilities, ClientJsonRpcMessage,
        ClientRequest, ContentBlock, DiscoverRequest, GetMeta, Implementation, InitializeRequest,
        InitializeRequestParams, InitializedNotification, ListToolsRequest, PingRequest,
        ProtocolVersion, RequestId, ServerJsonRpcMessage, ServerResult,
    },
    service::{serve_directly, QuitReason},
    transport::Transport,
    RoleServer,
};
use sco_discovery::core::py_strip;
use sco_pyjson::{dumps, loads, Map, Value};
use serde_json::json;
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader},
    sync::mpsc,
};

use super::{server, Backend, BackendError};

type Object = Map<String, Value>;
const MAX_FRAME: usize = 64 * 1024;
const MAX_RESPONSE: usize = 4 * 1024 * 1024;
const MODERN: &str = "2026-07-28";
const LEGACY: &str = "2025-11-25";
const VERSION_KEY: &str = "io.modelcontextprotocol/protocolVersion";
const CAPS_KEY: &str = "io.modelcontextprotocol/clientCapabilities";
const CLIENT_KEY: &str = "io.modelcontextprotocol/clientInfo";
const NEED_META: &str = "Modern MCP requests require _meta protocolVersion and clientCapabilities";
const NEED_INIT: &str = "initialize requires protocolVersion, capabilities and clientInfo";
const NEED_READY: &str = "Complete initialize and notifications/initialized before using tools";
const NO_CURSOR: &str = "No pagination cursor: the complete static tool list fits one response";
const TOO_LARGE: &str = "Result exceeds 4 MiB; narrow the request";

#[derive(PartialEq, Eq)]
enum State {
    New,
    Initializing,
    Ready,
}

// A typed transport avoids encoding and parsing each accepted frame a second
// time. At most one request and the single initialized notification are queued.
struct Link {
    requests: mpsc::UnboundedReceiver<ClientJsonRpcMessage>,
    replies: mpsc::UnboundedSender<ServerJsonRpcMessage>,
}

impl Transport<RoleServer> for Link {
    type Error = io::Error;

    fn send(
        &mut self,
        reply: ServerJsonRpcMessage,
    ) -> impl Future<Output = io::Result<()>> + Send + 'static {
        ready(self.replies.send(reply).map_err(|_| sdk_closed()))
    }

    async fn receive(&mut self) -> Option<ClientJsonRpcMessage> {
        self.requests.recv().await
    }

    async fn close(&mut self) -> io::Result<()> {
        self.requests.close();
        Ok(())
    }
}

fn sdk_closed() -> io::Error {
    io::Error::other("MCP service closed before replying")
}

struct Guard {
    state: State,
    next_id: i64,
    requests: mpsc::UnboundedSender<ClientJsonRpcMessage>,
    replies: mpsc::UnboundedReceiver<ServerJsonRpcMessage>,
}

pub(super) async fn serve<R, W>(reader: R, writer: W, backend: Arc<dyn Backend>) -> io::Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let handler = server::Handler::new(backend)?;
    let (requests, inbound) = mpsc::unbounded_channel();
    let (outbound, replies) = mpsc::unbounded_channel();
    let link = Link {
        requests: inbound,
        replies: outbound,
    };
    // A normal rmcp connection commits to the inline lifecycle on its first
    // stateless tool request. Python permits a legacy initialize even after it.
    // Run the SDK dispatcher directly; only the guard owns handshake admission.
    let mut sdk = serve_directly(handler, link, None);
    let guard = Guard {
        state: State::New,
        next_id: 0,
        requests,
        replies,
    };
    let result = guard.run(reader, writer, sdk.service()).await;
    if let QuitReason::JoinError(error) = sdk.close().await.map_err(io::Error::other)? {
        return Err(io::Error::other(error));
    }
    result
}

enum Frame {
    Eof,
    Line,
    Oversized,
}

async fn read_frame<R: AsyncBufRead + Unpin>(
    source: &mut R,
    line: &mut Vec<u8>,
) -> io::Result<Frame> {
    line.clear();
    let mut oversized = false;
    loop {
        let bytes = source.fill_buf().await?;
        if bytes.is_empty() {
            return Ok(if oversized {
                Frame::Oversized
            } else if line.is_empty() {
                Frame::Eof
            } else {
                Frame::Line
            });
        }
        let newline = bytes.iter().position(|&byte| byte == b'\n');
        let used = newline.map_or(bytes.len(), |index| index + 1);
        if !oversized {
            if used > MAX_FRAME - line.len() {
                oversized = true;
            } else {
                line.extend_from_slice(&bytes[..used]);
            }
        }
        source.consume(used);
        if newline.is_some() {
            return Ok(if oversized {
                Frame::Oversized
            } else {
                Frame::Line
            });
        }
    }
}

impl Guard {
    async fn run<R, W>(
        mut self,
        reader: R,
        mut writer: W,
        handler: &server::Handler,
    ) -> io::Result<()>
    where
        R: AsyncRead + Unpin,
        W: AsyncWrite + Unpin,
    {
        let mut source = BufReader::new(reader);
        let mut line = Vec::new();
        loop {
            let mut reply = match read_frame(&mut source, &mut line).await? {
                Frame::Eof => return Ok(()),
                Frame::Oversized => {
                    error_line(Value::Null, fault(-32600, "Input frame exceeds 64 KiB"))
                }
                Frame::Line => match loads(&line) {
                    Err(_) => error_line(Value::Null, fault(-32700, "Parse error")),
                    Ok(value) => match self.dispatch(value, handler).await? {
                        Some(reply) => reply,
                        None => continue,
                    },
                },
            };
            reply.push('\n');
            let write = async {
                writer.write_all(reply.as_bytes()).await?;
                writer.flush().await
            };
            if let Err(error) = write.await {
                return match error.kind() {
                    io::ErrorKind::BrokenPipe
                    | io::ErrorKind::ConnectionReset
                    | io::ErrorKind::ConnectionAborted => Ok(()),
                    _ => Err(error),
                };
            }
        }
    }

    fn send(&self, message: ClientJsonRpcMessage) -> io::Result<()> {
        self.requests.send(message).map_err(|_| sdk_closed())
    }

    async fn request(
        &mut self,
        request: ClientRequest,
    ) -> io::Result<Result<ServerResult, BackendError>> {
        let id = RequestId::Number(self.next_id);
        self.next_id = self.next_id.wrapping_add(1);
        self.send(ClientJsonRpcMessage::request(request, id.clone()))?;
        // Only the SDK owns the sender. Its exit drops the sender and wakes
        // this receive, even when a request has already left our queue.
        let reply = self.replies.recv().await.ok_or_else(sdk_closed)?;
        let Some((result, Some(reply_id))) = reply.into_result() else {
            return Err(io::Error::other(
                "MCP service did not return an identified reply",
            ));
        };
        if reply_id != id {
            return Err(io::Error::other(
                "MCP service returned the wrong request id",
            ));
        }
        match result {
            Ok(result) => Ok(Ok(result)),
            Err(error) => Ok(Err(server::unpack_error(error)?)),
        }
    }

    async fn dispatch(
        &mut self,
        value: Value,
        handler: &server::Handler,
    ) -> io::Result<Option<String>> {
        let invalid = || fault(-32600, "Invalid JSON-RPC request");
        let Value::Object(mut root) = value else {
            return Ok(Some(error_line(Value::Null, invalid())));
        };
        let id = root.remove("id");
        let method = root.remove("method");
        let method = method.as_ref().and_then(Value::as_str);
        let protocol = root.get("jsonrpc").and_then(Value::as_str);
        let Some(method) = method.filter(|_| protocol == Some("2.0")) else {
            let id = id.filter(valid_id).unwrap_or(Value::Null);
            return Ok(Some(error_line(id, invalid())));
        };
        let Some(id) = id else {
            if method == "notifications/initialized" && self.state == State::Initializing {
                let notification = InitializedNotification::default().into();
                self.send(ClientJsonRpcMessage::notification(notification))?;
                self.state = State::Ready;
            }
            return Ok(None);
        };
        if !valid_id(&id) {
            return Ok(Some(error_line(
                Value::Null,
                fault(-32600, "Invalid request ID"),
            )));
        }
        let params = match root.remove("params") {
            None => Object::new(),
            Some(Value::Object(params)) => params,
            Some(_) => {
                return Ok(Some(error_line(
                    id,
                    fault(-32602, "Parameters must be an object"),
                )));
            }
        };
        let (request, modern) = match self.route(method, params, handler) {
            Ok(request) => request,
            Err(error) => return Ok(Some(error_line(id, error))),
        };
        let result = match self.request(request).await? {
            Ok(result) => result,
            Err(error) => return Ok(Some(error_line(id, error))),
        };
        let body = sdk_body(method, result)?;
        if method == "initialize" {
            self.state = State::Initializing;
        }
        let mut reply = envelope(id, "result", decorate(body, method, modern)?);
        let mut encoded = dumps(&reply);
        // Python includes the final LF in this cap, and applies it to successful
        // RPC envelopes only. A replacement is not subjected to the cap again.
        if encoded.len() >= MAX_RESPONSE {
            reply["result"] = decorate(handler.error_result(TOO_LARGE), method, modern)?;
            encoded = dumps(&reply);
        }
        Ok(Some(encoded))
    }

    fn route(
        &self,
        method: &str,
        mut params: Object,
        handler: &server::Handler,
    ) -> Result<(ClientRequest, bool), BackendError> {
        let meta = params.get("_meta").and_then(Value::as_object);
        let reserved = meta.is_some_and(|meta| {
            [VERSION_KEY, CAPS_KEY, CLIENT_KEY]
                .into_iter()
                .any(|key| meta.contains_key(key))
        });
        let tools = matches!(method, "tools/list" | "tools/call");
        let modern = method != "initialize"
            && (method == "server/discover" || reserved || (tools && self.state == State::New));
        if modern {
            validate_modern(meta)?;
        } else if tools && self.state != State::Ready {
            return Err(fault(-32600, NEED_READY));
        }
        let mut request: ClientRequest = match method {
            "initialize" => {
                if self.state != State::New {
                    return Err(fault(-32600, "Already initialized"));
                }
                let Some((name, version)) = params.get("clientInfo").and_then(identity) else {
                    return Err(fault(-32602, NEED_INIT));
                };
                if nonblank(params.get("protocolVersion")).is_none()
                    || !params.get("capabilities").is_some_and(Value::is_object)
                {
                    return Err(fault(-32602, NEED_INIT));
                }
                // Python ignores capabilities' contents and accepts any nonblank
                // offered revision. Pin the SDK peer as well as its initialize reply.
                let init = InitializeRequestParams::new(
                    ClientCapabilities::default(),
                    Implementation::new(name, version),
                )
                .with_protocol_version(ProtocolVersion::V_2025_11_25);
                InitializeRequest::new(init).into()
            }
            "ping" if !modern => PingRequest::default().into(),
            "server/discover" => {
                if params.len() != 1 {
                    return Err(fault(
                        -32602,
                        "server/discover accepts only request metadata",
                    ));
                }
                DiscoverRequest::default().into()
            }
            "tools/list" => {
                if params.contains_key("cursor") {
                    return Err(fault(-32602, NO_CURSOR));
                }
                ListToolsRequest::default().into()
            }
            "tools/call" => {
                let Some(Value::String(name)) = params.remove("name") else {
                    return Err(fault(-32602, "Unknown tool"));
                };
                if !handler.has_tool(&name) {
                    return Err(fault(-32602, "Unknown tool"));
                }
                let arguments = match params.remove("arguments") {
                    None => Object::new(),
                    Some(Value::Object(arguments)) => arguments,
                    _ => return Err(fault(-32602, "Tool arguments must be an object")),
                };
                let call = CallToolRequestParams::new(name).with_arguments(arguments);
                CallToolRequest::new(call).into()
            }
            _ => return Err(fault(-32601, "Method not found")),
        };
        if modern {
            // The reference checks only the shape of capabilities. Passing their
            // contents to rmcp's narrower typed decoder would reject valid frames.
            let meta = request.get_meta_mut();
            meta.set_protocol_version(ProtocolVersion::V_2026_07_28);
            meta.set_client_capabilities(ClientCapabilities::default());
        }
        Ok((request, modern))
    }
}

fn valid_id(id: &Value) -> bool {
    id.is_string() || id.is_i64() || id.is_u64()
}

fn nonblank(value: Option<&Value>) -> Option<&str> {
    value?.as_str().filter(|s| !py_strip(s).is_empty())
}

fn identity(value: &Value) -> Option<(&str, &str)> {
    Some((
        nonblank(value.get("name"))?,
        nonblank(value.get("version"))?,
    ))
}

fn validate_modern(meta: Option<&Object>) -> Result<(), BackendError> {
    let missing = || fault(-32602, NEED_META);
    let meta = meta.ok_or_else(missing)?;
    let version = nonblank(meta.get(VERSION_KEY)).ok_or_else(missing)?;
    if !meta.get(CAPS_KEY).is_some_and(Value::is_object) {
        return Err(missing());
    }
    if meta
        .get(CLIENT_KEY)
        .is_some_and(|info| !info.is_null() && identity(info).is_none())
    {
        return Err(fault(-32602, "clientInfo must contain name and version"));
    }
    match version {
        MODERN => Ok(()),
        LEGACY => Err(fault(
            -32602,
            "2025-11-25 requires the initialize handshake",
        )),
        _ => Err(BackendError {
            code: -32022,
            message: "Unsupported protocol version".into(),
            data: Some(json!({"supported": [MODERN, LEGACY], "requested": version})),
        }),
    }
}

fn fault(code: i64, message: &str) -> BackendError {
    BackendError {
        code,
        message: message.into(),
        data: None,
    }
}

// Move values (including large structured results) into their wire order.
fn fields<const N: usize>(pairs: [(&str, Value); N]) -> Value {
    Value::Object(pairs.into_iter().map(|(k, v)| (k.into(), v)).collect())
}

fn envelope(id: Value, key: &str, body: Value) -> Value {
    fields([("jsonrpc", "2.0".into()), ("id", id), (key, body)])
}

fn error_line(id: Value, error: BackendError) -> String {
    let mut body = fields([
        ("code", error.code.into()),
        ("message", error.message.into()),
    ]);
    if let Some(data) = error.data.filter(|data| !data.is_null()) {
        body["data"] = data;
    }
    dumps(&envelope(id, "error", body))
}

fn sdk_body(method: &str, result: ServerResult) -> io::Result<Value> {
    match (method, result) {
        ("ping", ServerResult::EmptyResult(body)) => Ok(serde_json::to_value(body)?),
        ("initialize", ServerResult::InitializeResult(body)) => Ok(serde_json::to_value(body)?),
        ("server/discover", ServerResult::DiscoverResult(body)) => Ok(json!({
            "supportedVersions": body.supported_versions,
            "capabilities": body.capabilities,
        })),
        ("tools/list", ServerResult::ListToolsResult(body)) => Ok(json!({"tools": body.tools})),
        ("tools/call", ServerResult::CallToolResult(body)) => {
            let (Some(data), Some(is_error)) = (body.structured_content, body.is_error) else {
                return Err(io::Error::other("incomplete tool result"));
            };
            let mut content = Vec::with_capacity(body.content.len());
            for block in body.content {
                content.push(match block {
                    ContentBlock::Text(text)
                        if text.meta.is_none() && text.annotations.is_none() =>
                    {
                        fields([("type", "text".into()), ("text", text.text.into())])
                    }
                    block => serde_json::to_value(block)?,
                });
            }
            Ok(fields([
                ("content", Value::Array(content)),
                ("structuredContent", data),
                ("isError", is_error.into()),
            ]))
        }
        _ => Err(io::Error::other("unexpected result from MCP service")),
    }
}

fn decorate(mut body: Value, method: &str, modern: bool) -> io::Result<Value> {
    if modern {
        let object = body
            .as_object_mut()
            .ok_or_else(|| io::Error::other("invalid result object"))?;
        object.insert("resultType".into(), "complete".into());
        object.insert(
            "_meta".into(),
            json!({"io.modelcontextprotocol/serverInfo": {
                "name": server::SERVER_NAME, "version": server::SERVER_VERSION,
            }}),
        );
        if matches!(method, "server/discover" | "tools/list") {
            object.insert("ttlMs".into(), 0.into());
            object.insert("cacheScope".into(), "public".into());
        }
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::io::{duplex, AsyncReadExt};

    const HELLO: &str = concat!(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"client","version":"1"}}}"#,
        "\n"
    );
    const READY: &str = "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n";
    const HELLO_REPLY: &str = concat!(
        r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-11-25","capabilities":{"tools":{}},"serverInfo":{"name":"sco-core-mcp","version":"1.1.0"}}}"#,
        "\n"
    );
    const TOOL: &str = r#"{"name":"echo","title":"Echo","description":"Repeat arguments","inputSchema":{"type":"object","properties":{}},"annotations":{"readOnlyHint":true,"destructiveHint":false,"idempotentHint":true,"openWorldHint":false}}"#;
    const COMPLETE: &str = r#","resultType":"complete","_meta":{"io.modelcontextprotocol/serverInfo":{"name":"sco-core-mcp","version":"1.1.0"}}"#;
    const CACHE: &str = r#","ttlMs":0,"cacheScope":"public""#;
    const DISCOVER: &str =
        r#""supportedVersions":["2026-07-28","2025-11-25"],"capabilities":{"tools":{}}"#;
    const ECHO_X: &str = r#""content":[{"type":"text","text":"{\"arguments\":{\"x\":1},\"provenance\":{}}"}],"structuredContent":{"arguments":{"x":1},"provenance":{}},"isError":false"#;
    const ECHO_EMPTY: &str = r#""content":[{"type":"text","text":"{\"arguments\":{},\"provenance\":{}}"}],"structuredContent":{"arguments":{},"provenance":{}},"isError":false"#;
    const DEADLINE: Duration = Duration::from_secs(15);

    #[derive(Default)]
    struct Fixture {
        large_list: bool,
    }

    impl Backend for Fixture {
        fn tools(&self) -> Vec<Value> {
            let mut tool = json!({
                "name": "echo",
                "title": "Echo",
                "description": "Repeat arguments",
                "inputSchema": {"type": "object", "properties": {}},
                "annotations": {
                    "readOnlyHint": true, "destructiveHint": false,
                    "idempotentHint": true, "openWorldHint": false,
                },
            });
            if self.large_list {
                tool["description"] = "x".repeat(MAX_RESPONSE).into();
            }
            vec![tool]
        }

        fn call(&self, name: &str, arguments: Option<&Value>) -> Result<Value, BackendError> {
            assert_eq!(name, "echo", "unknown tools must not reach the backend");
            let Some(arguments) = arguments.filter(|v| v.is_object()) else {
                panic!("expected the Python argument object, including its empty default");
            };
            match arguments.get("kind").and_then(Value::as_str) {
                Some("invalid-result") => Ok(Value::Bool(false)),
                #[cfg(panic = "unwind")]
                Some("panic") => panic!("backend exception"),
                Some("rpc") => {
                    let Some(code) = arguments["code"].as_i64() else {
                        panic!("RPC error fixture needs an integer code");
                    };
                    Err(BackendError {
                        code,
                        message: "Backend refusal".into(),
                        data: arguments.get("data").cloned(),
                    })
                }
                Some("refuse") => {
                    let Some(reason) = arguments["reason"].as_str() else {
                        panic!("refusal fixture needs a reason");
                    };
                    Ok(self.error_result(reason))
                }
                Some("padding") => {
                    let Some(count) = arguments["count"].as_u64() else {
                        panic!("padding fixture needs a byte count");
                    };
                    let mut result = json!({
                        "content": [{"type": "text", "text": ""}],
                        "structuredContent": {},
                        "isError": false,
                    });
                    let ch = if arguments["escaped"].as_bool() == Some(true) {
                        "é"
                    } else {
                        "x"
                    };
                    result["content"][0]["text"] = ch.repeat(count as usize).into();
                    Ok(result)
                }
                _ => Ok(shaped(
                    json!({"arguments": arguments, "provenance": {}}),
                    false,
                )),
            }
        }

        fn error_result(&self, text: &str) -> Value {
            shaped(json!({"error": text, "provenance": {}}), true)
        }
    }

    fn shaped(data: Value, is_error: bool) -> Value {
        json!({
            "content": [{"type": "text", "text": dumps(&data)}],
            "structuredContent": data,
            "isError": is_error,
        })
    }

    async fn exchange(input: &[u8], backend: Fixture) -> io::Result<(io::Result<()>, String)> {
        let (mut source, reader) = duplex(4096);
        let (writer, mut target) = duplex(4096);
        let send = async {
            source.write_all(input).await?;
            source.shutdown().await
        };
        let receive = async {
            let mut output = String::new();
            target.read_to_string(&mut output).await?;
            Ok::<_, io::Error>(output)
        };
        let (status, sent, output) = tokio::time::timeout(DEADLINE, async {
            tokio::join!(
                crate::mcp::serve(reader, writer, Arc::new(backend)),
                send,
                receive
            )
        })
        .await
        .map_err(io::Error::other)?;
        sent?;
        Ok((status, output?))
    }

    async fn wire(input: impl AsRef<[u8]>) -> io::Result<String> {
        let (status, text) = exchange(input.as_ref(), Fixture::default()).await?;
        status?;
        Ok(text)
    }

    fn req(id: i64, method: &str, params: Value) -> String {
        dumps(&json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})) + "\n"
    }

    fn modern(mut params: Value) -> Value {
        params["_meta"] = json!({
            "io.modelcontextprotocol/protocolVersion": "2026-07-28",
            "io.modelcontextprotocol/clientCapabilities": {},
        });
        params
    }

    fn result(id: &str, members: &str) -> String {
        [
            "{\"jsonrpc\":\"2.0\",\"id\":",
            id,
            ",\"result\":{",
            members,
            "}}\n",
        ]
        .concat()
    }

    fn error(id: &str, code: i64, message: &str) -> String {
        format!("{{\"jsonrpc\":\"2.0\",\"id\":{id},\"error\":{{\"code\":{code},\"message\":\"{message}\"}}}}\n")
    }

    fn list(id: &str, is_modern: bool) -> String {
        let mut members = [r#""tools":["#, TOOL, "]"].concat();
        if is_modern {
            members.push_str(COMPLETE);
            members.push_str(CACHE);
        }
        result(id, &members)
    }

    fn refusal(reason: &str) -> String {
        [
            r#""content":[{"type":"text","text":"{\"error\":\""#,
            reason,
            r#"\",\"provenance\":{}}"}],"structuredContent":{"error":""#,
            reason,
            r#"","provenance":{}},"isError":true"#,
        ]
        .concat()
    }

    #[tokio::test]
    async fn legacy_replies_match_captured_field_order() -> io::Result<()> {
        let mut input = [HELLO, READY].concat();
        input.push_str(&req(2, "tools/list", json!({"unused":42})));
        input.push_str(&req(
            3,
            "tools/call",
            json!({
                "name":"echo", "arguments":{"x":1}, "_meta":{"progressToken":[]},
                "inputResponses":97, "requestState":false,
            }),
        ));
        input.push_str(&req(4, "tools/call", json!({"name":"echo"})));
        assert_eq!(
            wire(input).await?,
            [
                HELLO_REPLY.into(),
                list("2", false),
                result("3", ECHO_X),
                result("4", ECHO_EMPTY)
            ]
            .concat()
        );
        Ok(())
    }

    #[tokio::test]
    async fn typed_tool_call_preserves_python_strings_numbers_and_key_order() -> io::Result<()> {
        let call = concat!(
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"echo","arguments":{"z":"\ud800","a":"é\u007f","f":0.00001,"u":18446744073709551615}}}"#,
            "\n"
        );
        let members = concat!(
            r#""content":[{"type":"text","text":"{\"arguments\":{\"z\":\"\\ud800\",\"a\":\"\\u00e9\\u007f\",\"f\":1e-05,\"u\":18446744073709551615},\"provenance\":{}}"}],"#,
            r#""structuredContent":{"arguments":{"z":"\ud800","a":"\u00e9\u007f","f":1e-05,"u":18446744073709551615},"provenance":{}},"isError":false"#
        );
        assert_eq!(
            wire([HELLO, READY, call].concat()).await?,
            HELLO_REPLY.to_owned() + &result("2", members)
        );
        Ok(())
    }

    #[tokio::test]
    async fn stateless_discover_list_and_call_match_captured_envelope() -> io::Result<()> {
        let mut metadata = modern(json!({}));
        metadata["_meta"]["io.modelcontextprotocol/clientInfo"] = Value::Null;
        metadata["_meta"]["io.modelcontextprotocol/clientCapabilities"] = json!({"roots":false});
        let input = [
            req(3, "server/discover", metadata),
            req(4, "tools/list", modern(json!({"unused":"x"}))),
            req(
                5,
                "tools/call",
                modern(json!({"name":"echo","arguments":{"x":1}})),
            ),
        ]
        .concat();
        let expected = [
            result("3", &[DISCOVER, COMPLETE, CACHE].concat()),
            list("4", true),
            result("5", &[ECHO_X, COMPLETE].concat()),
        ]
        .concat();
        assert_eq!(wire(input).await?, expected);
        Ok(())
    }

    #[tokio::test]
    async fn both_lifecycles_can_be_interleaved_on_one_connection() -> io::Result<()> {
        let mut init = modern(json!({
            "protocolVersion":"2024-11-05", "capabilities":{"roots":17},
            "clientInfo":{"name":"c","version":"1","icons":false},
        }));
        init["_meta"]["io.modelcontextprotocol/protocolVersion"] = "unknown".into();
        let input = [
            req(7, "tools/list", modern(json!({}))),
            req(8, "ping", json!({})),
            req(1, "initialize", init),
            req(9, "ping", json!({})),
            req(10, "tools/list", modern(json!({}))),
            READY.into(),
            req(11, "tools/list", json!({"_meta":{"progressToken":7}})),
            req(12, "tools/call", modern(json!({"name":"echo"}))),
            req(13, "ping", json!({})),
        ]
        .concat();
        let expected = [
            list("7", true),
            result("8", ""),
            HELLO_REPLY.into(),
            result("9", ""),
            list("10", true),
            list("11", false),
            result("12", &[ECHO_EMPTY, COMPLETE].concat()),
            result("13", ""),
        ]
        .concat();
        assert_eq!(wire(input).await?, expected);
        for offered in ["2026-07-28", " unknown "] {
            let input = HELLO.replace("2025-11-25", offered) + READY + &req(2, "ping", json!({}));
            assert_eq!(
                wire(input).await?,
                HELLO_REPLY.to_owned() + &result("2", "")
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn every_load_failure_is_an_unidentified_parse_error() -> io::Result<()> {
        let mut bytes = b"\xff\n{\n{\"a\":1,\"a\":1}\nNaN\nInfinity\n-Infinity\n".to_vec();
        bytes.extend_from_slice("\"\u{10f800}\"\n".as_bytes());
        bytes.extend_from_slice("[".repeat(sco_pyjson::MAX_DEPTH + 1).as_bytes());
        bytes.extend_from_slice("]".repeat(sco_pyjson::MAX_DEPTH + 1).as_bytes());
        bytes.push(b'\n');
        assert_eq!(
            wire(bytes).await?,
            error("null", -32700, "Parse error").repeat(8)
        );
        Ok(())
    }

    #[tokio::test]
    async fn invalid_request_shape_precedes_id_validation() -> io::Result<()> {
        let input = concat!(
            "[]\nnull\n",
            r#"{"jsonrpc":2,"id":"seven","method":"ping"}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":-3,"method":false}"#,
            "\n",
            r#"{"jsonrpc":null,"id":[],"method":"ping"}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":8,"result":{}}"#,
            "\n",
        );
        let expected: String = ["null", "null", "\"seven\"", "-3", "null", "8"]
            .into_iter()
            .map(|id| error(id, -32600, "Invalid JSON-RPC request"))
            .collect();
        assert_eq!(wire(input).await?, expected);
        Ok(())
    }

    #[tokio::test]
    async fn invalid_ids_are_not_echoed() -> io::Result<()> {
        let ids = [
            "null",
            "false",
            "true",
            "1.0",
            "-2e0",
            "{}",
            "[]",
            "18446744073709551616",
            "-9223372036854775809",
        ];
        let mut input = String::new();
        for id in ids {
            input.push_str(&format!(
                "{{\"jsonrpc\":\"2.0\",\"method\":\"ping\",\"params\":false,\"id\":{id}}}\n"
            ));
        }
        assert_eq!(
            wire(input).await?,
            error("null", -32600, "Invalid request ID").repeat(ids.len())
        );
        Ok(())
    }

    #[tokio::test]
    async fn valid_numeric_and_string_ids_survive_sdk_id_translation() -> io::Result<()> {
        let mut input = String::new();
        let mut expected = String::new();
        for (sent, echoed) in [
            ("-9223372036854775808", "-9223372036854775808"),
            ("9223372036854775807", "9223372036854775807"),
            ("18446744073709551615", "18446744073709551615"),
            ("-0", "0"),
            (r#""017""#, r#""017""#),
            (r#""""#, r#""""#),
            ("\"\u{1d11e}\\u007f\"", r#""\ud834\udd1e\u007f""#),
            (r#""\ud800!""#, r#""\ud800!""#),
        ] {
            input.push_str(
                &[
                    "{\"jsonrpc\":\"2.0\",\"method\":\"ping\",\"id\":",
                    sent,
                    "}\n",
                ]
                .concat(),
            );
            expected.push_str(&result(echoed, ""));
        }
        assert_eq!(wire(input).await?, expected);
        Ok(())
    }

    #[tokio::test]
    async fn identified_requests_require_object_params_before_method_routing() -> io::Result<()> {
        let input = [
            req(1, "initialize", Value::Null),
            req(2, "tools/list", json!([])),
            req(3, "absent", json!("x")),
        ]
        .concat();
        let expected: String = ["1", "2", "3"]
            .into_iter()
            .map(|id| error(id, -32602, "Parameters must be an object"))
            .collect();
        assert_eq!(wire(input).await?, expected);
        Ok(())
    }

    #[tokio::test]
    async fn modern_metadata_faults_precede_version_and_method_faults() -> io::Result<()> {
        let mut input = String::new();
        let mut expected = String::new();
        for params in [
            json!({}),
            json!({"_meta":false}),
            json!({"_meta":{"progressToken":7}}),
            json!({"_meta":{"io.modelcontextprotocol/protocolVersion":"\u{1c}","io.modelcontextprotocol/clientCapabilities":{}}}),
            json!({"_meta":{"io.modelcontextprotocol/protocolVersion":"unknown","io.modelcontextprotocol/clientCapabilities":[]}}),
        ] {
            input.push_str(&req(2, "tools/list", params));
            expected.push_str(&error(
                "2",
                -32602,
                "Modern MCP requests require _meta protocolVersion and clientCapabilities",
            ));
        }
        for info in [json!(false), json!({}), json!({"name":"c","version":" \t"})] {
            let mut params = modern(json!({}));
            params["_meta"]["io.modelcontextprotocol/protocolVersion"] = "unknown".into();
            params["_meta"]["io.modelcontextprotocol/clientInfo"] = info;
            input.push_str(&req(3, "absent", params));
            expected.push_str(&error(
                "3",
                -32602,
                "clientInfo must contain name and version",
            ));
        }
        assert_eq!(wire(input).await?, expected);
        Ok(())
    }

    #[tokio::test]
    async fn unsupported_version_and_legacy_version_use_distinct_errors() -> io::Result<()> {
        let mut bad = modern(json!({}));
        bad["_meta"]["io.modelcontextprotocol/protocolVersion"] = " 2026-07-28".into();
        let mut old = modern(json!({}));
        old["_meta"]["io.modelcontextprotocol/protocolVersion"] = "2025-11-25".into();
        let input = req(2, "server/discover", bad) + &req(3, "ping", old);
        let expected = concat!(
            r#"{"jsonrpc":"2.0","id":2,"error":{"code":-32022,"message":"Unsupported protocol version","data":{"supported":["2026-07-28","2025-11-25"],"requested":" 2026-07-28"}}}"#,
            "\n"
        ).to_owned() + &error("3", -32602, "2025-11-25 requires the initialize handshake");
        assert_eq!(wire(input).await?, expected);
        Ok(())
    }

    #[tokio::test]
    async fn invalid_initialize_does_not_advance_and_a_second_initialize_is_refused(
    ) -> io::Result<()> {
        let mut input = String::new();
        let mut expected = String::new();
        for params in [
            json!({}),
            json!({"protocolVersion":" ","capabilities":{},"clientInfo":{"name":"c","version":"1"}}),
            json!({"protocolVersion":"v","capabilities":false,"clientInfo":{"name":"c","version":"1"}}),
            json!({"protocolVersion":"v","capabilities":{},"clientInfo":{"name":"\u{1e}","version":"1"}}),
            json!({"protocolVersion":"v","capabilities":{},"clientInfo":{"name":"c"}}),
        ] {
            input.push_str(&req(3, "initialize", params));
            expected.push_str(&error(
                "3",
                -32602,
                "initialize requires protocolVersion, capabilities and clientInfo",
            ));
        }
        input.push_str(HELLO);
        expected.push_str(HELLO_REPLY);
        for notification in ["", READY] {
            input.push_str(notification);
            input.push_str(&req(3, "initialize", json!({})));
            expected.push_str(&error("3", -32600, "Already initialized"));
        }
        assert_eq!(wire(input).await?, expected);
        Ok(())
    }

    #[tokio::test]
    async fn legacy_tools_wait_for_the_initialized_notification() -> io::Result<()> {
        let mut input = req(0, "tools/call", json!({})) + HELLO;
        input.push_str(&req(2, "tools/list", json!({"cursor":null})));
        input.push_str(&req(
            3,
            "tools/call",
            json!({"name":"absent","arguments":null}),
        ));
        input.push_str(READY);
        input.push_str(&req(4, "tools/list", json!({})));
        let expected = [
            error(
                "0",
                -32602,
                "Modern MCP requests require _meta protocolVersion and clientCapabilities",
            ),
            HELLO_REPLY.into(),
            error(
                "2",
                -32600,
                "Complete initialize and notifications/initialized before using tools",
            ),
            error(
                "3",
                -32600,
                "Complete initialize and notifications/initialized before using tools",
            ),
            list("4", false),
        ]
        .concat();
        assert_eq!(wire(input).await?, expected);
        Ok(())
    }

    #[tokio::test]
    async fn unknown_methods_discover_extras_and_list_cursors_have_reference_faults(
    ) -> io::Result<()> {
        let input = [
            req(1, "absent", json!({})),
            req(2, "ping", modern(json!({}))),
            req(3, "server/discover", modern(json!({"other":null}))),
            req(4, "tools/list", modern(json!({"cursor":null}))),
            req(5, "notifications/initialized", json!({})),
            HELLO.into(),
            READY.into(),
            req(6, "tools/list", json!({"cursor":""})),
        ]
        .concat();
        let expected = [
            error("1", -32601, "Method not found"),
            error("2", -32601, "Method not found"),
            error("3", -32602, "server/discover accepts only request metadata"),
            error(
                "4",
                -32602,
                "No pagination cursor: the complete static tool list fits one response",
            ),
            error("5", -32601, "Method not found"),
            HELLO_REPLY.into(),
            error(
                "6",
                -32602,
                "No pagination cursor: the complete static tool list fits one response",
            ),
        ]
        .concat();
        assert_eq!(wire(input).await?, expected);
        Ok(())
    }

    #[tokio::test]
    async fn tool_name_is_checked_before_arguments_in_both_eras() -> io::Result<()> {
        for inline in [false, true] {
            let mut input = if inline {
                String::new()
            } else {
                [HELLO, READY].concat()
            };
            let mut expected = if inline {
                String::new()
            } else {
                HELLO_REPLY.into()
            };
            for (params, message) in [
                (json!({}), "Unknown tool"),
                (json!({"name":false}), "Unknown tool"),
                (
                    json!({"name":"get_symbol","arguments":false}),
                    "Unknown tool",
                ),
                (
                    json!({"name":"echo","arguments":null}),
                    "Tool arguments must be an object",
                ),
                (
                    json!({"name":"echo","arguments":[]}),
                    "Tool arguments must be an object",
                ),
            ] {
                input.push_str(&req(
                    2,
                    "tools/call",
                    if inline { modern(params) } else { params },
                ));
                expected.push_str(&error("2", -32602, message));
            }
            assert_eq!(wire(input).await?, expected);
        }
        Ok(())
    }

    #[tokio::test]
    async fn schema_handler_and_rate_refusals_are_tool_results() -> io::Result<()> {
        let mut input = [HELLO, READY].concat();
        let mut expected = HELLO_REPLY.to_owned();
        for reason in [
            "Unknown or missing argument; consult tools/list inputSchema",
            "Unknown symbol or stable ID; use search_api",
            "Tool rate limit: 120 calls per 60 seconds; retry later",
        ] {
            let params = json!({"name":"echo","arguments":{"kind":"refuse","reason":reason}});
            input.push_str(&req(2, "tools/call", params.clone()));
            expected.push_str(&result("2", &refusal(reason)));
            input.push_str(&req(3, "tools/call", modern(params)));
            expected.push_str(&result("3", &(refusal(reason) + COMPLETE)));
        }
        assert_eq!(wire(input).await?, expected);
        Ok(())
    }

    #[tokio::test]
    async fn backend_rpc_errors_keep_their_codes_data_and_lack_of_decoration() -> io::Result<()> {
        let mut input = String::new();
        let mut expected = String::new();
        for code in [-32602, -32002, i64::from(i32::MIN), i64::MAX] {
            let data = json!({"z":1,"a":null});
            input.push_str(&req(
                9,
                "tools/call",
                modern(json!({
                    "name":"echo", "arguments":{"kind":"rpc","code":code,"data":data},
                })),
            ));
            expected.push_str(&format!(
                "{{\"jsonrpc\":\"2.0\",\"id\":9,\"error\":{{\"code\":{code},\"message\":\"Backend refusal\",\"data\":{{\"z\":1,\"a\":null}}}}}}\n"
            ));
        }
        assert_eq!(wire(input).await?, expected);
        Ok(())
    }

    #[tokio::test]
    async fn rpc_errors_omit_absent_and_null_data_in_both_eras() -> io::Result<()> {
        let mut input = [HELLO, READY].concat();
        let mut expected = HELLO_REPLY.to_owned();
        for code in [-32602, i64::MAX] {
            let absent = json!({"kind":"rpc","code":code});
            let null = json!({"kind":"rpc","code":code,"data":null});
            for args in [absent, null] {
                let params = json!({"name":"echo","arguments":args});
                input.push_str(&req(4, "tools/call", params.clone()));
                input.push_str(&req(5, "tools/call", modern(params)));
                expected.push_str(&error("4", code, "Backend refusal"));
                expected.push_str(&error("5", code, "Backend refusal"));
            }
        }
        assert_eq!(wire(input).await?, expected);
        Ok(())
    }

    #[tokio::test]
    async fn backend_exception_ends_serving_without_a_wire_error() -> io::Result<()> {
        for kind in [
            "invalid-result",
            #[cfg(panic = "unwind")]
            "panic",
        ] {
            let input = HELLO.to_owned()
                + READY
                + &req(
                    2,
                    "tools/call",
                    json!({"name":"echo","arguments":{"kind":kind}}),
                )
                + &req(3, "ping", json!({}));
            let (status, output) = exchange(input.as_bytes(), Fixture::default()).await?;
            assert!(status.is_err());
            assert_eq!(output, HELLO_REPLY);
        }
        Ok(())
    }

    #[tokio::test]
    async fn notifications_produce_no_line_and_do_not_validate_params() -> io::Result<()> {
        let mut input = concat!(
            r#"{"jsonrpc":"2.0","method":"notifications/initialized","params":false}"#,
            "\n",
            r#"{"jsonrpc":"2.0","method":"initialize","params":null}"#,
            "\n",
            r#"{"jsonrpc":"2.0","method":"tools/call","params":[]}"#,
            "\n",
            r#"{"jsonrpc":"2.0","method":"absent"}"#,
            "\n",
        )
        .to_owned();
        assert_eq!(wire(&input).await?, "");
        input.push_str(HELLO);
        input.push_str(
            "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\",\"params\":false}\n",
        );
        input.push_str(READY);
        input.push_str(&req(2, "tools/list", json!({})));
        assert_eq!(
            wire(input).await?,
            HELLO_REPLY.to_owned() + &list("2", false)
        );
        Ok(())
    }

    #[tokio::test]
    async fn burst_retains_reply_order_even_when_ids_repeat() -> io::Result<()> {
        let mut input = String::new();
        let mut expected = String::new();
        for n in 0..32 {
            let id = (n * 17) % 13;
            let (arguments, echo) = if n % 2 == 0 {
                (json!({}), ECHO_EMPTY)
            } else {
                (json!({"x":1}), ECHO_X)
            };
            input.push_str(&req(
                id,
                "tools/call",
                modern(json!({"name":"echo","arguments":arguments})),
            ));
            expected.push_str(&result(&id.to_string(), &[echo, COMPLETE].concat()));
            input.push_str("{\n");
            expected.push_str(&error("null", -32700, "Parse error"));
            input.push_str(READY);
            input.push_str(&req(id, "ping", json!({})));
            expected.push_str(&result(&id.to_string(), ""));
        }
        assert_eq!(wire(input).await?, expected);
        Ok(())
    }

    #[tokio::test]
    async fn crlf_blank_headers_and_unterminated_final_lines() -> io::Result<()> {
        let input = concat!(
            " \t{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"} \r\n",
            "\r\nContent-Length: 42\n",
            " {\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}\t",
        );
        assert_eq!(
            wire(input).await?,
            result("1", "") + &error("null", -32700, "Parse error").repeat(2) + &result("2", "")
        );
        assert_eq!(wire("").await?, "");
        assert_eq!(wire(" \t").await?, error("null", -32700, "Parse error"));
        Ok(())
    }

    #[tokio::test]
    async fn frame_limit_counts_lf_drains_through_eof_and_resumes() -> io::Result<()> {
        let ping = b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}";
        let mut limit = ping.to_vec();
        limit.resize(MAX_FRAME, b' ');
        let mut input = limit[..MAX_FRAME - 1].to_vec();
        input.push(b'\n');
        input.extend_from_slice(&limit);
        input.push(b'\n');
        input.extend(std::iter::repeat_n(b'x', MAX_FRAME * 3));
        input.push(b'\n');
        input.extend_from_slice(&limit);
        let too_long = error("null", -32600, "Input frame exceeds 64 KiB");
        assert_eq!(
            wire(input).await?,
            result("1", "") + &too_long.repeat(2) + &result("1", "")
        );
        limit.push(b' ');
        assert_eq!(wire(limit).await?, too_long);
        Ok(())
    }

    #[tokio::test]
    async fn reply_limit_counts_ascii_escapes_and_lf_without_truncation() -> io::Result<()> {
        let base = result(
            "6",
            r#""content":[{"type":"text","text":""}],"structuredContent":{},"isError":false"#,
        );
        let exact = MAX_RESPONSE - base.len();
        let mut input = [HELLO, READY].concat();
        for count in [exact, exact + 1] {
            input.push_str(&req(
                6,
                "tools/call",
                json!({"name":"echo","arguments":{"kind":"padding","count":count}}),
            ));
        }
        input.push_str(&req(
            7,
            "tools/call",
            modern(json!({
                "name":"echo","arguments":{"kind":"padding","count":800_000,"escaped":true},
            })),
        ));
        let output = wire(input).await?;
        let mut lines = output.split_inclusive('\n');
        assert_eq!(lines.next(), Some(HELLO_REPLY));
        let Some(accepted) = lines.next() else {
            panic!("missing boundary reply");
        };
        assert_eq!(accepted.len(), MAX_RESPONSE);
        assert!(accepted.ends_with("\"structuredContent\":{},\"isError\":false}}\n"));
        let refused = refusal("Result exceeds 4 MiB; narrow the request");
        assert_eq!(lines.next(), Some(result("6", &refused).as_str()));
        assert_eq!(
            lines.next(),
            Some(result("7", &(refused + COMPLETE)).as_str())
        );
        assert_eq!(lines.next(), None);
        Ok(())
    }

    #[tokio::test]
    async fn oversized_modern_list_replacement_keeps_list_cache_hints() -> io::Result<()> {
        let input = req(4, "tools/list", modern(json!({})));
        let (status, output) = exchange(input.as_bytes(), Fixture { large_list: true }).await?;
        status?;
        let expected = refusal("Result exceeds 4 MiB; narrow the request") + COMPLETE + CACHE;
        assert_eq!(output, result("4", &expected));
        Ok(())
    }

    #[tokio::test]
    async fn closed_stdout_succeeds_with_stdin_still_open() -> io::Result<()> {
        let (mut input, reader) = duplex(4096);
        let (writer, output) = duplex(4096);
        drop(output);
        input
            .write_all(req(1, "ping", json!({})).as_bytes())
            .await?;
        let status = tokio::time::timeout(
            DEADLINE,
            crate::mcp::serve(reader, writer, Arc::new(Fixture::default())),
        )
        .await
        .map_err(io::Error::other)?;
        drop(input);
        status
    }

    #[tokio::test]
    async fn sdk_termination_after_receiving_a_request_wakes_the_guard() -> io::Result<()> {
        let (requests, mut inbound) = mpsc::unbounded_channel();
        let (outbound, replies) = mpsc::unbounded_channel();
        let mut guard = Guard {
            state: State::New,
            next_id: 0,
            requests,
            replies,
        };
        let stop = async move {
            assert!(inbound.recv().await.is_some());
            drop(outbound);
        };
        let (outcome, ()) = tokio::time::timeout(DEADLINE, async {
            tokio::join!(guard.request(PingRequest::default().into()), stop)
        })
        .await
        .map_err(io::Error::other)?;
        assert!(outcome.is_err());
        Ok(())
    }
}
