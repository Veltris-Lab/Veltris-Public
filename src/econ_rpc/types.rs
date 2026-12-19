//! JSON-RPC 2.0 envelope handling and parameter access (Phase 116).
//!
//! Everything here is **pure**: bytes in, `serde_json::Value` out. It never
//! panics on hostile input — a malformed body becomes a `-32700` response, an
//! ill-formed request object becomes `-32600`, and a request is only dispatched
//! once it is known to be well formed.
//!
//! # Notifications
//!
//! A request without an `id` member is a notification: it is executed and
//! **nothing is returned**, including on error (JSON-RPC 2.0 §4.1). A batch of
//! only notifications produces no response body at all.
//!
//! # Batches
//!
//! An array is executed element-by-element in order; each element gets its own
//! response object, and responses are returned in request order. An empty array
//! is an invalid request. A batch whose elements are all notifications returns
//! nothing.

use serde_json::{Value, json};

use super::errors::{INVALID_PARAMS, INVALID_REQUEST, PARSE_ERROR, RpcError};

/// The JSON-RPC version string this server speaks.
pub const JSONRPC_VERSION: &str = "2.0";

/// A well-formed request ready for dispatch.
#[derive(Clone, PartialEq, Debug)]
pub struct RpcRequest {
    /// The method name.
    pub method: String,
    /// The parameters (absent becomes `null`).
    pub params: Params,
    /// The request id, or `None` for a notification.
    pub id: Option<Value>,
}

/// Method parameters, accepted either positionally (an array) or by name (an
/// object). Accessors are typed and return [`RpcError`] rather than panicking.
#[derive(Clone, PartialEq, Debug)]
pub struct Params(Value);

impl Params {
    /// Wrap a raw params value (`null`, array, or object).
    pub fn new(v: Value) -> Params {
        Params(v)
    }
    /// An empty parameter set.
    pub fn none() -> Params {
        Params(Value::Null)
    }
    /// The raw value.
    pub fn raw(&self) -> &Value {
        &self.0
    }
    /// Whether no parameters were supplied.
    pub fn is_empty(&self) -> bool {
        match &self.0 {
            Value::Null => true,
            Value::Array(a) => a.is_empty(),
            Value::Object(o) => o.is_empty(),
            _ => false,
        }
    }

    /// The parameter at `index` (positional) or `name` (named), if present.
    pub fn get(&self, index: usize, name: &str) -> Option<&Value> {
        match &self.0 {
            Value::Array(a) => a.get(index),
            Value::Object(o) => o.get(name),
            _ => None,
        }
    }

    fn missing(name: &str) -> RpcError {
        RpcError::new(INVALID_PARAMS, format!("missing parameter '{name}'"))
    }
    fn wrong(name: &str, want: &str) -> RpcError {
        RpcError::new(INVALID_PARAMS, format!("parameter '{name}' must be {want}"))
    }

    /// A required string parameter.
    pub fn string(&self, index: usize, name: &str) -> Result<String, RpcError> {
        match self.get(index, name) {
            Some(Value::String(s)) => Ok(s.clone()),
            Some(_) => Err(Params::wrong(name, "a string")),
            None => Err(Params::missing(name)),
        }
    }

    /// An optional string parameter.
    pub fn opt_string(&self, index: usize, name: &str) -> Result<Option<String>, RpcError> {
        match self.get(index, name) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(s)) => Ok(Some(s.clone())),
            Some(_) => Err(Params::wrong(name, "a string")),
        }
    }

    /// A required non-negative integer parameter.
    pub fn u64(&self, index: usize, name: &str) -> Result<u64, RpcError> {
        match self.get(index, name) {
            Some(Value::Number(n)) => n.as_u64().ok_or_else(|| {
                RpcError::new(
                    INVALID_PARAMS,
                    format!("parameter '{name}' must be a non-negative integer"),
                )
            }),
            Some(_) => Err(Params::wrong(name, "a non-negative integer")),
            None => Err(Params::missing(name)),
        }
    }

    /// An optional non-negative integer parameter.
    pub fn opt_u64(&self, index: usize, name: &str) -> Result<Option<u64>, RpcError> {
        match self.get(index, name) {
            None | Some(Value::Null) => Ok(None),
            _ => self.u64(index, name).map(Some),
        }
    }

    /// An optional boolean parameter.
    pub fn opt_bool(&self, index: usize, name: &str) -> Result<Option<bool>, RpcError> {
        match self.get(index, name) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::Bool(b)) => Ok(Some(*b)),
            Some(_) => Err(Params::wrong(name, "a boolean")),
        }
    }

    /// A required array parameter.
    pub fn array(&self, index: usize, name: &str) -> Result<Vec<Value>, RpcError> {
        match self.get(index, name) {
            Some(Value::Array(a)) => Ok(a.clone()),
            Some(_) => Err(Params::wrong(name, "an array")),
            None => Err(Params::missing(name)),
        }
    }

    /// A required 32-byte hex parameter (a hash, txid, or `pkh`).
    pub fn hash32(&self, index: usize, name: &str) -> Result<[u8; 32], RpcError> {
        let s = self.string(index, name)?;
        let bytes = hex::decode(&s).map_err(|_| Params::wrong(name, "hex"))?;
        if bytes.len() != 32 {
            return Err(RpcError::new(
                INVALID_PARAMS,
                format!("parameter '{name}' must be 32 bytes of hex"),
            ));
        }
        let mut out = [0u8; 32];
        out.copy_from_slice(&bytes);
        Ok(out)
    }

    /// A required hex-blob parameter, bounded by `max` bytes.
    pub fn hex_blob(&self, index: usize, name: &str, max: usize) -> Result<Vec<u8>, RpcError> {
        let s = self.string(index, name)?;
        if s.len() / 2 > max {
            return Err(RpcError::new(
                INVALID_PARAMS,
                format!("parameter '{name}' exceeds {max} bytes"),
            ));
        }
        hex::decode(&s).map_err(|_| Params::wrong(name, "hex"))
    }
}

// ---------------------------------------------------------------------------
// Envelope
// ---------------------------------------------------------------------------

/// What a body parsed into.
#[derive(Clone, PartialEq, Debug)]
pub enum Incoming {
    /// One request.
    Single(Result<RpcRequest, (Option<Value>, RpcError)>),
    /// A batch, in request order.
    Batch(Vec<Result<RpcRequest, (Option<Value>, RpcError)>>),
    /// The body was not valid JSON.
    ParseError,
    /// The body was valid JSON but not a request or a non-empty batch.
    InvalidRequest,
}

/// Parse a request body without ever panicking.
pub fn parse_incoming(body: &str) -> Incoming {
    let value: Value = match serde_json::from_str(body) {
        Ok(v) => v,
        Err(_) => return Incoming::ParseError,
    };
    match value {
        Value::Array(items) => {
            if items.is_empty() {
                return Incoming::InvalidRequest;
            }
            Incoming::Batch(items.into_iter().map(parse_one).collect())
        }
        Value::Object(_) => Incoming::Single(parse_one(value)),
        _ => Incoming::InvalidRequest,
    }
}

/// Validate one request object. On failure the id is recovered when it is usable,
/// so the client can still correlate the error.
fn parse_one(v: Value) -> Result<RpcRequest, (Option<Value>, RpcError)> {
    let obj = match v.as_object() {
        Some(o) => o,
        None => {
            return Err((
                None,
                RpcError::new(INVALID_REQUEST, "request must be an object"),
            ));
        }
    };
    // An id must be a string, a number, or null; anything else is unusable and the
    // error is reported with a null id.
    let id = match obj.get("id") {
        None => None,
        Some(Value::Null) => Some(Value::Null),
        Some(v @ Value::String(_)) | Some(v @ Value::Number(_)) => Some(v.clone()),
        Some(_) => {
            return Err((
                None,
                RpcError::new(INVALID_REQUEST, "id must be a string, a number, or null"),
            ));
        }
    };
    match obj.get("jsonrpc") {
        Some(Value::String(s)) if s == JSONRPC_VERSION => {}
        _ => {
            return Err((
                id,
                RpcError::new(INVALID_REQUEST, "jsonrpc must be \"2.0\""),
            ));
        }
    }
    let method = match obj.get("method") {
        Some(Value::String(s)) => s.clone(),
        _ => {
            return Err((
                id,
                RpcError::new(INVALID_REQUEST, "method must be a string"),
            ));
        }
    };
    let params = match obj.get("params") {
        None | Some(Value::Null) => Params::none(),
        Some(v @ Value::Array(_)) | Some(v @ Value::Object(_)) => Params::new(v.clone()),
        Some(_) => {
            return Err((
                id,
                RpcError::new(INVALID_REQUEST, "params must be an array or an object"),
            ));
        }
    };
    Ok(RpcRequest { method, params, id })
}

/// A success response.
pub fn success(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": JSONRPC_VERSION, "result": result, "id": id })
}

/// An error response.
pub fn failure(id: Value, error: &RpcError) -> Value {
    json!({ "jsonrpc": JSONRPC_VERSION, "error": error.to_json(), "id": id })
}

/// The response for an unparseable body.
pub fn parse_error_response() -> Value {
    failure(
        Value::Null,
        &RpcError::new(PARSE_ERROR, "invalid JSON was received"),
    )
}

/// The response for a body that is valid JSON but not a request.
pub fn invalid_request_response() -> Value {
    failure(
        Value::Null,
        &RpcError::new(INVALID_REQUEST, "the request is not a valid Request object"),
    )
}
