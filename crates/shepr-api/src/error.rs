use super::schema::{ErrorBody, ErrorResponse, ResponseResult, SuccessResponse};

/// Stable error categories, with one source for enum variants and wire codes.
macro_rules! api_error_codes {
    ($($variant:ident => $wire:literal,)+) => {
        #[derive(Debug, Clone, PartialEq, Eq)]
        pub enum ApiErrorCode {
            $($variant,)+
            /// A code introduced by a newer or different server build.
            Unknown(String),
        }

        impl ApiErrorCode {
            pub fn as_str(&self) -> &str {
                match self {
                    $(Self::$variant => $wire,)+
                    Self::Unknown(value) => value,
                }
            }

            fn from_wire(value: String) -> Self {
                match value.as_str() {
                    $($wire => Self::$variant,)+
                    _ => Self::Unknown(value),
                }
            }
        }

        impl serde::Serialize for ApiErrorCode {
            fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
            where
                S: serde::Serializer,
            {
                serializer.serialize_str(self.as_str())
            }
        }

        impl<'de> serde::Deserialize<'de> for ApiErrorCode {
            fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
            where
                D: serde::Deserializer<'de>,
            {
                let value = <String as serde::Deserialize>::deserialize(deserializer)?;
                Ok(Self::from_wire(value))
            }
        }
    };
}

api_error_codes! {
    AgentExplainUnavailable => "agent_explain_unavailable",
    InvalidPrompt => "invalid_prompt",
    RestorePending => "restore_pending",
    StaleOffer => "stale_offer",
    InvalidProfile => "invalid_profile",
    ProfileChanged => "profile_changed",
    ProfileLookupFailed => "profile_lookup_failed",
    LaunchUnconfirmed => "launch_unconfirmed",
    LauncherUnavailable => "launcher_unavailable",
    InvalidAgent => "invalid_agent",
    InvalidRequest => "invalid_request",
    InvalidPaneId => "invalid_pane_id",
    PaneNotFound => "pane_not_found",
    PaneTerminalUnavailable => "pane_terminal_unavailable",
    SerializationError => "serialization_error",
    ServerUnavailable => "server_unavailable",
    TransportError => "transport_error",
    InvalidResponse => "invalid_response",
    SubmissionReplaced => "submission_replaced",
    Timeout => "timeout",
    EndpointBusy => "endpoint_busy",
    ServerBootMismatch => "server_boot_mismatch",
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApiErrorPayload {
    Message(String),
    PaneNotFound { pane_id: String },
}

impl ApiErrorPayload {
    fn into_message(self) -> String {
        match self {
            Self::Message(message) => message,
            Self::PaneNotFound { pane_id } => format!("pane {pane_id} not found"),
        }
    }
}

/// Only a producer that knows the operation never reached its handoff
/// may report a refusal. Missing evidence, including older replies, is
/// inconclusive even when the error code describes a server failure.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureStage {
    Refused,
    #[default]
    Unconfirmed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiError {
    pub stage: FailureStage,
    pub code: ApiErrorCode,
    pub payload: ApiErrorPayload,
}

impl ApiError {
    pub fn new(code: ApiErrorCode, message: impl Into<String>) -> Self {
        Self {
            // EndpointBusy is reserved for admission limits.
            stage: if code == ApiErrorCode::EndpointBusy {
                FailureStage::Refused
            } else {
                FailureStage::Unconfirmed
            },
            code,
            payload: ApiErrorPayload::Message(message.into()),
        }
    }

    pub fn refused(mut self) -> Self {
        self.stage = FailureStage::Refused;
        self
    }

    pub fn pane_not_found(pane_id: impl Into<String>) -> Self {
        Self {
            stage: FailureStage::Unconfirmed,
            code: ApiErrorCode::PaneNotFound,
            payload: ApiErrorPayload::PaneNotFound {
                pane_id: pane_id.into(),
            },
        }
    }

    pub fn into_message(self) -> String {
        self.payload.into_message()
    }

    pub fn into_body(self) -> ErrorBody {
        let pane_id = match &self.payload {
            ApiErrorPayload::PaneNotFound { pane_id } => Some(pane_id.clone()),
            ApiErrorPayload::Message(_) => None,
        };
        ErrorBody {
            code: self.code,
            message: self.payload.into_message(),
            pane_id,
            stage: self.stage,
        }
    }
}

pub type ApiResult = Result<ResponseResult, ApiError>;

pub fn encode_result(id: String, result: ApiResult) -> String {
    encode_result_with_outcome(id, result).body
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ApiLogOutcome {
    Ok,
    Timeout,
    Error,
    ClientDisconnected,
}

impl ApiLogOutcome {
    // Emit the log outcome only after request handling has kept the result typed.
    pub(crate) const fn outcome(self) -> shepr_platform::Outcome {
        match self {
            Self::Ok => shepr_platform::Outcome::Ok,
            Self::Timeout => shepr_platform::Outcome::Timeout,
            Self::Error => shepr_platform::Outcome::Error,
            Self::ClientDisconnected => shepr_platform::Outcome::Disconnected,
        }
    }
}

#[derive(Debug)]
pub(crate) struct EncodedApiResponse {
    pub(crate) body: String,
    pub(crate) outcome: ApiLogOutcome,
}

pub(crate) fn encode_result_with_outcome(id: String, result: ApiResult) -> EncodedApiResponse {
    let outcome = match &result {
        Ok(_) => ApiLogOutcome::Ok,
        Err(error) if error.code == ApiErrorCode::Timeout => ApiLogOutcome::Timeout,
        Err(_) => ApiLogOutcome::Error,
    };
    let response = match result {
        Ok(result) => {
            let response = SuccessResponse { id, result };
            super::serialize_response_or_error_with_outcome(&response.id, &response)
        }
        Err(error) => {
            let response = ErrorResponse {
                id: Some(id),
                error: error.into_body(),
            };
            super::serialize_response_or_error_with_outcome(
                response.id.as_deref().unwrap_or_default(),
                &response,
            )
        }
    };
    EncodedApiResponse {
        body: response.body,
        outcome: if response.outcome == ApiLogOutcome::Error {
            ApiLogOutcome::Error
        } else {
            outcome
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_pane_has_a_typed_payload_and_preserves_the_wire_error() {
        let error = ApiError::pane_not_found("w1:p7");
        assert_eq!(error.code, ApiErrorCode::PaneNotFound);
        assert_eq!(
            error.payload,
            ApiErrorPayload::PaneNotFound {
                pane_id: "w1:p7".into()
            },
        );
        let body = error.refused().into_body();
        assert_eq!(body.message, "pane w1:p7 not found");
        assert_eq!(body.pane_id.as_deref(), Some("w1:p7"));
        assert_eq!(body.stage, FailureStage::Refused);
    }

    #[test]
    fn an_unfamiliar_answer_without_a_stage_cannot_establish_refusal() {
        let body: ErrorBody = serde_json::from_str(
            r#"{"code":"new_server_error","message":"failed"}"#,
        )
        .expect("cross-build error");
        assert_eq!(body.code, ApiErrorCode::Unknown("new_server_error".into()));
        assert_eq!(body.stage, FailureStage::Unconfirmed);
    }

    #[test]
    fn unknown_wire_error_codes_are_preserved() {
        let code: ApiErrorCode =
            serde_json::from_str("\"new_server_error\"").expect("string error codes decode");
        assert_eq!(code, ApiErrorCode::Unknown("new_server_error".into()));
        assert_eq!(
            serde_json::to_string(&code).expect("error codes encode as strings"),
            "\"new_server_error\""
        );
    }
}
