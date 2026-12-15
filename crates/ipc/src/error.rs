use thiserror::Error;

/// Something wrong with a message, or with the pipe itself.
#[derive(Debug, Error)]
pub enum IpcError {
    #[error("A message from the game was longer than {limit} bytes and was refused.")]
    TooLong { limit: usize },

    #[error("A message from the game was not valid JSON ({detail}).")]
    Json { detail: String },

    #[error("A message from the game was not understood. {reason}")]
    Invalid { reason: String },

    #[error("The request is not valid. {reason}")]
    BadRequest { reason: String },

    #[error("The connection to the game was lost.")]
    Io(#[from] std::io::Error),

    #[error(
        "Zazam's plugin is not running in this game. Check that BepInEx and the Zazam plugin are installed, and restart the game once after installing them."
    )]
    NotRunning,

    #[error("The game is already connected to another Zazam window, or it is not answering.")]
    Busy,

    #[error(
        "The game did not answer in time. It may be paused while its window is in the background."
    )]
    TimedOut,

    #[error(
        "Another program (PID {actual}) answered instead of the game (PID {expected}), so Zazam did not connect."
    )]
    WrongServer { expected: u32, actual: u32 },

    #[error(
        "Windows refused the connection. If the game runs as administrator, start it normally or run Zazam as administrator too."
    )]
    AccessDenied,

    #[error("The game refused the connection ({code:?}). {message}")]
    Refused {
        code: crate::ErrorCode,
        message: String,
    },

    #[error("Windows could not create a session token.")]
    Random,

    #[error("The LOCALAPPDATA folder is not set, so Zazam cannot hand over its session token.")]
    NoLocalAppData,

    #[error("Zazam could not write its session token file.")]
    TokenFile(#[source] std::io::Error),

    #[error("Talking to the game failed (Windows error 0x{code:08X}).")]
    Windows { code: u32 },
}

impl IpcError {
    pub(crate) fn windows(e: &windows::core::Error) -> Self {
        IpcError::Windows {
            code: e.code().0 as u32,
        }
    }

    /// Turns a timed-out read or write into [`IpcError::TimedOut`].
    pub(crate) fn from_io(e: std::io::Error) -> Self {
        if e.kind() == std::io::ErrorKind::TimedOut {
            IpcError::TimedOut
        } else {
            IpcError::Io(e)
        }
    }
}
