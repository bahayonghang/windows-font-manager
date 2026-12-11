//! Three-tier Agent permission gate and strict confirmation validation (`ADR-0004` / Issue #10).
//!
//! System font protection sits below permissions and is never bypassed at any tier.
//! - **L0 (`L0ReadOnly`)**: always allowed on all channels.
//! - **L1 (`L1Reversible`)**: GUI always allowed; CLI / stdio MCP / Named Pipe allowed unless the
//!   named client has an explicit `allow_l1: false` override; HTTP API denied by default unless
//!   `allow_l1_http: true` or the named client has `allow_l1: true`.
//! - **L2 (`L2Dangerous`)**: GUI always allowed; all Agent/CLI channels denied by default unless
//!   policy enables L2 (globally or per client, without an explicit `false` override) **AND**
//!   `confirm_raw` is strictly the JSON boolean `true`.

use font_core::model::{AgentPolicyConfig, ClientPermission};
use serde::{Deserialize, Deserializer, Serialize, de};
use serde_json::Value;
use thiserror::Error;

/// Permission tier required by an operation (`ADR-0004`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionTier {
    L0ReadOnly,
    L1Reversible,
    L2Dangerous,
}

impl PermissionTier {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::L0ReadOnly => "l0_read_only",
            Self::L1Reversible => "l1_reversible",
            Self::L2Dangerous => "l2_dangerous",
        }
    }
}

/// Originating control channel for a service operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallerChannel {
    Gui,
    Cli,
    StdioMcp,
    HttpApi,
    NamedPipe,
}

impl CallerChannel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Gui => "gui",
            Self::Cli => "cli",
            Self::StdioMcp => "stdio_mcp",
            Self::HttpApi => "http_api",
            Self::NamedPipe => "named_pipe",
        }
    }
}

/// Identity and confirmation metadata supplied by the caller of a `FontService` operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallerContext {
    pub channel: CallerChannel,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirm_raw: Option<Value>,
}

impl CallerContext {
    pub fn gui() -> Self {
        Self {
            channel: CallerChannel::Gui,
            client_name: None,
            confirm_raw: None,
        }
    }

    pub fn cli() -> Self {
        Self {
            channel: CallerChannel::Cli,
            client_name: None,
            confirm_raw: None,
        }
    }

    pub fn stdio_mcp(client: impl Into<String>) -> Self {
        let name = client.into();
        let trimmed = name.trim();
        Self {
            channel: CallerChannel::StdioMcp,
            client_name: (!trimmed.is_empty()).then(|| trimmed.to_owned()),
            confirm_raw: None,
        }
    }

    pub fn http(client: impl Into<String>) -> Self {
        let name = client.into();
        let trimmed = name.trim();
        Self {
            channel: CallerChannel::HttpApi,
            client_name: (!trimmed.is_empty()).then(|| trimmed.to_owned()),
            confirm_raw: None,
        }
    }

    pub fn named_pipe(client: Option<String>) -> Self {
        Self {
            channel: CallerChannel::NamedPipe,
            client_name: client
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty()),
            confirm_raw: None,
        }
    }

    pub fn with_client_name(mut self, name: impl Into<String>) -> Self {
        let s = name.into();
        let trimmed = s.trim();
        self.client_name = (!trimmed.is_empty()).then(|| trimmed.to_owned());
        self
    }

    pub fn with_confirm(mut self, confirm: bool) -> Self {
        self.confirm_raw = Some(Value::Bool(confirm));
        self
    }

    pub fn with_confirm_raw(mut self, raw: Value) -> Self {
        self.confirm_raw = Some(raw);
        self
    }
}

/// Strict JSON boolean confirmation wrapper for L2 dangerous operations.
///
/// Accepts ONLY a JSON boolean `true`. Strings (`"true"`, `"yes"`, `"1"`), integers (`1`, `0`),
/// `false`, `null`, arrays, and objects are explicitly rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct StrictConfirm(pub bool);

impl StrictConfirm {
    /// Validate an optional raw JSON value, succeeding ONLY on `Some(Value::Bool(true))`.
    pub fn validate_raw(raw: Option<&Value>, action: &str) -> Result<Self, PermissionError> {
        match raw {
            Some(Value::Bool(true)) => Ok(Self(true)),
            None => Err(PermissionError::ConfirmRequired {
                action: action.to_owned(),
                guidance: format!(
                    "action '{action}' is L2 dangerous and requires strict JSON boolean `confirm: true` (or CLI `--confirm`); missing `confirm`"
                ),
            }),
            Some(Value::Bool(false)) => Err(PermissionError::ConfirmRequired {
                action: action.to_owned(),
                guidance: format!(
                    "action '{action}' is L2 dangerous and requires strict JSON boolean `confirm: true` (received `false`)"
                ),
            }),
            Some(other) => Err(PermissionError::InvalidConfirm {
                action: action.to_owned(),
                received: other.to_string(),
                guidance: format!(
                    "action '{action}' requires strict JSON boolean `confirm: true`; non-boolean value `{other}` is rejected (strings like \"true\"/\"yes\"/\"1\" and numbers like 1/0 are not accepted)"
                ),
            }),
        }
    }
}

impl<'de> Deserialize<'de> for StrictConfirm {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct StrictBoolVisitor;

        impl<'de> de::Visitor<'de> for StrictBoolVisitor {
            type Value = StrictConfirm;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("strict JSON boolean `true`")
            }

            fn visit_bool<E>(self, v: bool) -> Result<Self::Value, E>
            where
                E: de::Error,
            {
                if v {
                    Ok(StrictConfirm(true))
                } else {
                    Err(E::custom("strict JSON boolean `true` is required"))
                }
            }
        }

        deserializer.deserialize_bool(StrictBoolVisitor)
    }
}

/// Strictly validate an L2 confirmation value, accepting ONLY JSON boolean `true`.
///
/// Rejects `None`, `false`, strings (`"true"`, `"1"`, `"yes"`), integers (`1`, `0`),
/// and all other JSON types with structured [`PermissionError`] codes.
pub fn parse_strict_confirm(val: Option<&Value>, action: &str) -> Result<bool, PermissionError> {
    StrictConfirm::validate_raw(val, action).map(|c| c.0)
}

/// Structured error returned when the three-tier permission gate blocks an operation.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PermissionError {
    #[error("permission denied for '{action}' ({tier:?} via {channel:?}): {guidance}")]
    PermissionDenied {
        action: String,
        tier: PermissionTier,
        channel: CallerChannel,
        client_name: Option<String>,
        guidance: String,
    },
    #[error("{guidance}")]
    ConfirmRequired { action: String, guidance: String },
    #[error("{guidance}")]
    InvalidConfirm {
        action: String,
        received: String,
        guidance: String,
    },
}

impl PermissionError {
    /// Stable machine-readable error code for JSON/CLI/MCP/HTTP consumers.
    pub fn code(&self) -> &'static str {
        match self {
            Self::PermissionDenied { .. } => "permission_denied",
            Self::ConfirmRequired { .. } => "confirm_required",
            Self::InvalidConfirm { .. } => "invalid_confirm",
        }
    }
}

/// Look up any per-client permission override configured in `agent_policy.clients`.
fn lookup_client_permission<'a>(
    policy: &'a AgentPolicyConfig,
    client_name: Option<&str>,
) -> Option<&'a ClientPermission> {
    let raw = client_name?.trim();
    if raw.is_empty() {
        return None;
    }
    if let Some(exact) = policy.clients.get(raw) {
        return Some(exact);
    }
    policy
        .clients
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(raw))
        .map(|(_, v)| v)
}

/// Evaluate whether `caller` is permitted to execute `action` at `tier` under `policy`.
///
/// System-font read-only protection lives below this gate and is never relaxed even when
/// this function returns `Ok(())`.
pub fn check_permission(
    policy: &AgentPolicyConfig,
    caller: &CallerContext,
    tier: PermissionTier,
    action: &str,
) -> Result<(), PermissionError> {
    match tier {
        PermissionTier::L0ReadOnly => Ok(()),
        PermissionTier::L1Reversible => check_l1(policy, caller, action),
        PermissionTier::L2Dangerous => check_l2(policy, caller, action),
    }
}

fn check_l1(
    policy: &AgentPolicyConfig,
    caller: &CallerContext,
    action: &str,
) -> Result<(), PermissionError> {
    if caller.channel == CallerChannel::Gui {
        return Ok(());
    }

    let client_perm = lookup_client_permission(policy, caller.client_name.as_deref());
    let client_l1 = client_perm.and_then(|c| c.allow_l1);

    let allowed = match caller.channel {
        CallerChannel::Gui => true,
        CallerChannel::Cli | CallerChannel::StdioMcp | CallerChannel::NamedPipe => {
            match client_l1 {
                Some(flag) => flag,
                None => policy.allow_reversible_mutations,
            }
        }
        CallerChannel::HttpApi => match client_l1 {
            Some(flag) => flag,
            None => policy.allow_l1_http,
        },
    };

    if allowed {
        return Ok(());
    }

    let guidance = match caller.channel {
        CallerChannel::HttpApi => match caller.client_name.as_deref() {
            Some(name) => format!(
                "L1 mutations over HTTP API are disabled for client '{name}'; set `agent_policy.allow_l1_http = true` or `agent_policy.clients.\"{name}\".allow_l1 = true` in config.json"
            ),
            None => "L1 mutations over HTTP API are disabled by default; set `agent_policy.allow_l1_http = true` or whitelist a client in `agent_policy.clients` in config.json".into(),
        },
        _ => match caller.client_name.as_deref() {
            Some(name) => format!(
                "L1 mutations are explicitly denied for client '{name}'; remove or set `agent_policy.clients.\"{name}\".allow_l1 = true` in config.json"
            ),
            None => "L1 reversible mutations are disabled in `agent_policy.allow_reversible_mutations` in config.json".into(),
        },
    };

    Err(PermissionError::PermissionDenied {
        action: action.to_owned(),
        tier: PermissionTier::L1Reversible,
        channel: caller.channel,
        client_name: caller.client_name.clone(),
        guidance,
    })
}

fn check_l2(
    policy: &AgentPolicyConfig,
    caller: &CallerContext,
    action: &str,
) -> Result<(), PermissionError> {
    if caller.channel == CallerChannel::Gui {
        return Ok(());
    }

    let client_perm = lookup_client_permission(policy, caller.client_name.as_deref());
    let client_l2 = client_perm.and_then(|c| c.allow_l2);
    let global_l2 = policy.allow_l2 || policy.allow_destructive_mutations;

    let policy_allows = match client_l2 {
        Some(flag) => flag,
        None => global_l2,
    };

    if !policy_allows {
        let guidance = match caller.client_name.as_deref() {
            Some(name) => format!(
                "L2 dangerous action '{action}' is denied for client '{name}'; enable `agent_policy.allow_l2 = true` or `agent_policy.clients.\"{name}\".allow_l2 = true` in config.json and pass strict boolean `confirm: true`"
            ),
            None => format!(
                "L2 dangerous action '{action}' is denied by default; enable `agent_policy.allow_l2 = true` in config.json and pass strict boolean `confirm: true` (or CLI `--confirm`)"
            ),
        };
        return Err(PermissionError::PermissionDenied {
            action: action.to_owned(),
            tier: PermissionTier::L2Dangerous,
            channel: caller.channel,
            client_name: caller.client_name.clone(),
            guidance,
        });
    }

    StrictConfirm::validate_raw(caller.confirm_raw.as_ref(), action)?;
    Ok(())
}
