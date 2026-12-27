use shopper_domain::{DomainError, ErrorCode, SourceError};

/// Error returned by every engine use case. The API, MCP and web layers map
/// it to their own envelopes without exposing storage details.
#[derive(Debug, Clone, thiserror::Error)]
pub enum EngineError {
    #[error("{code}: {message}")]
    Coded {
        code: ErrorCode,
        message: String,
        retryable: bool,
        retry_after_seconds: Option<u64>,
    },
    #[error("source error: {0}")]
    Source(SourceError),
    #[error("storage error")]
    Storage(String),
}

impl EngineError {
    pub fn coded(code: ErrorCode, message: impl Into<String>) -> Self {
        let retryable = code.is_transient();
        Self::Coded {
            code,
            message: message.into(),
            retryable,
            retry_after_seconds: None,
        }
    }

    pub fn code(&self) -> ErrorCode {
        match self {
            Self::Coded { code, .. } => *code,
            Self::Source(error) => error.code,
            Self::Storage(_) => ErrorCode::InternalError,
        }
    }

    pub fn message(&self) -> String {
        match self {
            Self::Coded { message, .. } => message.clone(),
            Self::Source(error) => error.message.clone(),
            // Never surface storage internals (they can contain SQL or paths).
            Self::Storage(_) => "internal error".to_owned(),
        }
    }

    pub fn retryable(&self) -> bool {
        match self {
            Self::Coded { retryable, .. } => *retryable,
            Self::Source(error) => error.is_transient(),
            Self::Storage(_) => false,
        }
    }

    pub fn retry_after_seconds(&self) -> Option<u64> {
        match self {
            Self::Coded {
                retry_after_seconds,
                ..
            } => *retry_after_seconds,
            Self::Source(error) => error.retry_after_seconds,
            Self::Storage(_) => None,
        }
    }

    pub fn http_status(&self) -> u16 {
        self.code().http_status()
    }
}

impl From<DomainError> for EngineError {
    fn from(error: DomainError) -> Self {
        match error {
            DomainError::Invalid { code, message } => Self::coded(code, message),
            DomainError::NotFound => Self::coded(ErrorCode::NotFound, "not found"),
            DomainError::Forbidden => Self::coded(ErrorCode::Forbidden, "forbidden"),
            DomainError::Conflict(message) => Self::coded(ErrorCode::Conflict, message),
            DomainError::Storage(detail) => {
                tracing::error!(error = %detail, "storage operation failed");
                Self::Storage(detail)
            }
        }
    }
}

impl From<SourceError> for EngineError {
    fn from(error: SourceError) -> Self {
        Self::Source(error)
    }
}
